//! DevTools: a docked panel with the current page's HTML source, a console
//! (captured messages plus a `>` prompt that evaluates JavaScript in the
//! page), a resources list, and the DLL plugin manager. The browser tab's
//! native WebView2 inspector can also be opened from the panel.

use std::path::PathBuf;

/// JavaScript injected into every browser tab. Captures console output into
/// `window.__acidifyConsole` and provides `window.__acidifyEval(code)`, which
/// evaluates code from the DevTools console and returns a JSON string.
pub const DEVTOOLS_PAGE_INIT: &str = r#"
window.__acidifyConsole = window.__acidifyConsole || [];
window.__acidifyPushConsole = function (level, text) {
  try {
    window.__acidifyConsole.push({ level: level, text: String(text).slice(0, 4000), time: new Date().toISOString() });
    if (window.__acidifyConsole.length > 200) {
      window.__acidifyConsole.splice(0, window.__acidifyConsole.length - 200);
    }
  } catch (e) {}
};
(function () {
  if (window.__acidifyConsoleInstalled) return;
  window.__acidifyConsoleInstalled = true;
  var format = function (args) {
    return args.map(function (arg) {
      if (typeof arg === 'string') return arg;
      try {
        var text = JSON.stringify(arg);
        return text === undefined ? String(arg) : text;
      } catch (e) { return String(arg); }
    }).join(' ');
  };
  ['log', 'info', 'warn', 'error', 'debug'].forEach(function (level) {
    var original = console[level] && console[level].bind(console);
    if (!original) return;
    console[level] = function () {
      window.__acidifyPushConsole(level, format(Array.prototype.slice.call(arguments)));
      return original.apply(null, arguments);
    };
  });
  window.addEventListener('error', function (event) {
    window.__acidifyPushConsole('error', event.message || String(event.error || 'Script error'));
  });
  window.addEventListener('unhandledrejection', function (event) {
    var reason = event.reason;
    window.__acidifyPushConsole('error', 'Unhandled rejection: ' + (reason && reason.message ? reason.message : String(reason)));
  });
})();
window.__acidifyEval = function (code) {
  try {
    var value = (0, eval)(code);
    var text;
    if (value === undefined) {
      text = 'undefined';
    } else if (typeof value === 'string') {
      text = value;
    } else {
      try { text = JSON.stringify(value, null, 2); } catch (e) { text = String(value); }
      if (text === undefined) text = String(value);
    }
    var result = { ok: true, value: String(text).slice(0, 8000) };
    window.__acidifyPushConsole('eval', '> ' + code + '\n' + result.value);
    return JSON.stringify(result);
  } catch (error) {
    var message = String(error && error.stack ? error.stack : error).slice(0, 8000);
    var failed = { ok: false, value: message };
    window.__acidifyPushConsole('error', '> ' + code + '\n' + message);
    return JSON.stringify(failed);
  }
};
"#;

/// Collects everything the DevTools panel shows about the current page:
/// serialized HTML (the rendered DOM), captured console entries, and the
/// page's scripts, stylesheets and images. Returns a JSON string.
pub const INSPECT_PAGE_JS: &str = r#"
(function () {
  try {
    var html = '<!doctype html>\n' + document.documentElement.outerHTML;
    var truncated = false;
    if (html.length > 1500000) { html = html.slice(0, 1500000); truncated = true; }
    var resources = [];
    document.querySelectorAll('script[src]').forEach(function (el) { resources.push({ kind: 'script', url: el.src }); });
    document.querySelectorAll('link[href]').forEach(function (el) { resources.push({ kind: el.rel || 'link', url: el.href }); });
    document.querySelectorAll('img[src]').forEach(function (el) { resources.push({ kind: 'image', url: el.src }); });
    try {
      (window.performance && performance.getEntriesByType('resource') || []).forEach(function (entry) {
        if (!resources.some(function (item) { return item.url === entry.name; })) {
          resources.push({ kind: 'resource', url: entry.name });
        }
      });
    } catch (e) {}
    return JSON.stringify({
      url: location.href,
      title: document.title || '',
      html: html,
      truncated: truncated,
      console: (window.__acidifyConsole || []).slice(-200),
      resources: resources.slice(0, 300)
    });
  } catch (error) {
    return JSON.stringify({
      error: String(error),
      url: location.href,
      title: '',
      html: '',
      truncated: false,
      console: [],
      resources: []
    });
  }
})()
"#;

#[cfg(windows)]
pub fn save_html_file_dialog(suggested_name: &str) -> Option<PathBuf> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct SaveFileNameW {
        struct_size: u32,
        owner: *mut c_void,
        instance: *mut c_void,
        filter: *const u16,
        custom_filter: *mut u16,
        max_custom_filter: u32,
        filter_index: u32,
        file: *mut u16,
        max_file: u32,
        file_title: *mut u16,
        max_file_title: u32,
        initial_dir: *const u16,
        title: *const u16,
        flags: u32,
        file_offset: u16,
        file_extension: u16,
        default_extension: *const u16,
        custom_data: isize,
        hook: Option<unsafe extern "system" fn() -> isize>,
        template_name: *const u16,
        reserved: *mut c_void,
        reserved_value: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetSaveFileNameW(dialog: *mut SaveFileNameW) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetActiveWindow() -> *mut c_void;
    }

    let filter = "HTML files\0*.html;*.htm\0All files\0*.*\0\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let title = "Save page source as HTML\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let extension = "html\0".encode_utf16().collect::<Vec<_>>();
    let mut file = vec![0u16; 32_768];
    for (slot, unit) in file.iter_mut().zip(suggested_name.encode_utf16()) {
        *slot = unit;
    }
    let mut dialog = SaveFileNameW {
        struct_size: std::mem::size_of::<SaveFileNameW>() as u32,
        owner: unsafe { GetActiveWindow() },
        instance: std::ptr::null_mut(),
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_custom_filter: 0,
        filter_index: 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: std::ptr::null(),
        title: title.as_ptr(),
        // OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST
        flags: 0x0000_0002 | 0x0000_0008 | 0x0000_0800,
        file_offset: 0,
        file_extension: 0,
        default_extension: extension.as_ptr(),
        custom_data: 0,
        hook: None,
        template_name: std::ptr::null(),
        reserved: std::ptr::null_mut(),
        reserved_value: 0,
        flags_ex: 0,
    };
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        return None;
    }
    let end = file.iter().position(|unit| *unit == 0)?;
    let mut path = PathBuf::from(std::ffi::OsString::from_wide(&file[..end]));
    let needs_extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| !matches!(extension.to_ascii_lowercase().as_str(), "html" | "htm"))
        .unwrap_or(true);
    if needs_extension {
        path.set_extension("html");
    }
    Some(path)
}

#[cfg(not(windows))]
pub fn save_html_file_dialog(_suggested_name: &str) -> Option<PathBuf> {
    None
}

pub const DEVTOOLS_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    :root { color-scheme: dark; font-family: "Segoe UI", Inter, system-ui, sans-serif; --page:#17191f; --surface:#111318; --raised:#202229; --hover:#24272e; --border:#30333a; --line:#2b2e35; --fg:#f3f1ed; --muted:#9296a0; --faint:#858a94; --accent:#aeca6d; --active:#292d34; --badge:#202229; --code-bg:#111318; background: var(--page); color: var(--fg); }
    :root[data-theme="light-green"] { color-scheme: light; --page:#f1f5e9; --surface:#e8efdf; --raised:#f8faf5; --hover:#e4ecd9; --border:#d3dfc6; --line:#dce5d2; --fg:#283321; --muted:#5f6958; --faint:#707a69; --accent:#648b39; --active:#dce9cf; --badge:#e8efdf; --code-bg:#f8faf5; }
    :root[data-theme="acid-green"] { color-scheme:light; --page:#e8f8cf; --surface:#d9efb5; --raised:#f5ffe8; --hover:#d5efad; --border:#b3d77d; --line:#d3eab0; --fg:#24351a; --muted:#4b6335; --faint:#607a47; --accent:#4d9b16; --active:#d2eca7; --badge:#e0f2c2; --code-bg:#f5ffe8; }
    :root[data-theme="fire"] { color-scheme:light; --page:#fff0e2; --surface:#ffe2ca; --raised:#fff6ed; --hover:#ffd9bb; --border:#efbd9a; --line:#f3d1b7; --fg:#422118; --muted:#80503c; --faint:#916450; --accent:#df432d; --active:#ffddc2; --badge:#ffe7d4; --code-bg:#fff6ed; }
    :root[data-theme="white"] { color-scheme: light; --page:#ffffff; --surface:#f2f2f2; --raised:#f8f8f8; --hover:#efefef; --border:#dddddd; --line:#e8e8e8; --fg:#282828; --muted:#686868; --faint:#777777; --accent:#557d35; --active:#e7e7e7; --badge:#f2f2f2; --code-bg:#fafafa; }
    :root[data-theme="black"] { --page:#101113; --surface:#08090a; --raised:#1c1d20; --hover:#252629; --border:#34363a; --line:#2b2c30; --fg:#f3f3f3; --muted:#a0a3a9; --faint:#858991; --accent:#b7e359; --active:#232529; --badge:#1b1d20; --code-bg:#08090a; }
    :root[data-theme="rainbow"] { color-scheme:light; --page:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --surface:#ffffff9e; --raised:#ffffffe0; --hover:#ffffffb3; --border:#d8b4e2; --line:#e7c8ef; --fg:#43224f; --muted:#7a557f; --faint:#96699e; --accent:#9333ea; --active:#ffffffcc; --badge:#ffffffb3; --code-bg:#ffffffd9; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    :root[data-theme="ocean"] { color-scheme:light; --page:#e8f2fc; --surface:#d9ebfa; --raised:#f4f9ff; --hover:#d3e8fa; --border:#aed4f2; --line:#c4def6; --fg:#0f2e4d; --muted:#4a6b8a; --faint:#5d7f9c; --accent:#0284c7; --active:#cfe6fb; --badge:#e2f0fd; --code-bg:#f4f9ff; }
    :root[data-theme="violet"] { color-scheme:dark; --page:#1b1338; --surface:#120b28; --raised:#261a4a; --hover:#2f2160; --border:#46326e; --line:#382a5e; --fg:#f1ebff; --muted:#b3a6d9; --faint:#9688bd; --accent:#c4b5fd; --active:#33255f; --badge:#241844; --code-bg:#120b28; }
    :root[data-theme="sunset"] { color-scheme:light; --page:#fff0dd; --surface:#ffe3c2; --raised:#fff8ee; --hover:#ffdcb3; --border:#f2c184; --line:#f8d2a6; --fg:#4a2410; --muted:#8a5530; --faint:#9c6a44; --accent:#ea580c; --active:#ffdfc0; --badge:#ffe9d2; --code-bg:#fff8ee; }
    :root[data-theme="rose"] { color-scheme:light; --page:#fff0f6; --surface:#ffdfee; --raised:#fff8fb; --hover:#ffd3e4; --border:#f7b1cb; --line:#fad0e0; --fg:#4f1029; --muted:#8f4665; --faint:#a15d78; --accent:#db2777; --active:#ffd9e9; --badge:#ffe3ef; --code-bg:#fff8fb; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } }
    @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    * { box-sizing: border-box; }
    html, body { height: 100%; }
    body { margin: 0; display: flex; flex-direction: column; overflow: hidden; border-top: 1px solid var(--border); background: var(--page); color: var(--fg); font: 12px "Segoe UI", system-ui, sans-serif; }
    header { height: 42px; flex: none; display: flex; align-items: center; gap: 6px; padding: 0 10px; border-bottom: 1px solid var(--border); background: var(--surface); }
    .brand { font-size: 11px; font-weight: 750; letter-spacing: 1.2px; color: var(--accent); margin-right: 4px; }
    button, input, textarea { font: inherit; color: inherit; }
    button { cursor: pointer; border: 0; background: transparent; }
    .dtab { height: 29px; padding: 0 11px; border-radius: 8px; color: var(--muted); font-size: 11px; font-weight: 650; }
    .dtab:hover { background: var(--hover); color: var(--fg); }
    .dtab.active { background: var(--active); color: var(--accent); }
    .hgroup { margin-left: auto; display: flex; align-items: center; gap: 5px; }
    .hbtn { height: 29px; padding: 0 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--raised); color: var(--fg); font-size: 11px; font-weight: 600; }
    .hbtn:hover { background: var(--hover); }
    .close { width: 29px; height: 29px; border-radius: 8px; background: var(--raised); color: var(--muted); font-size: 16px; }
    .close:hover { color: var(--fg); }
    main { flex: 1; min-height: 0; display: flex; flex-direction: column; }
    .pane { flex: 1; min-height: 0; display: none; flex-direction: column; }
    .pane.visible { display: flex; }
    .toolbar { flex: none; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; padding: 7px 10px; border-bottom: 1px solid var(--line); background: var(--surface); }
    .toolbar .meta { min-width: 0; flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--muted); font-size: 11px; }
    .toolbar .meta b { color: var(--fg); font-weight: 650; }
    .tbtn { height: 27px; padding: 0 9px; border: 1px solid var(--border); border-radius: 7px; background: var(--raised); font-size: 11px; font-weight: 600; }
    .tbtn:hover { background: var(--hover); }
    .tbtn:disabled { opacity: .45; cursor: default; }
    .search { height: 27px; width: 170px; padding: 0 9px; border: 1px solid var(--border); border-radius: 7px; outline: 0; background: var(--raised); font-size: 11px; }
    .search:focus { border-color: var(--accent); }
    .check { display: inline-flex; align-items: center; gap: 5px; color: var(--muted); font-size: 11px; cursor: pointer; }
    .check input { accent-color: var(--accent); margin: 0; }
    .scroll { flex: 1; min-height: 0; overflow: auto; background: var(--code-bg); }
    .srcline { display: flex; min-height: 17px; line-height: 17px; }
    .srcline:hover { background: var(--hover); }
    .srcline .no { width: 46px; flex: none; padding-right: 10px; text-align: right; color: var(--faint); font: 10px ui-monospace, Consolas, monospace; line-height: 17px; user-select: none; border-right: 1px solid var(--line); margin-right: 10px; }
    .srcline code { white-space: pre; font: 11px ui-monospace, Consolas, monospace; color: var(--fg); }
    .scroll.wrap .srcline code { white-space: pre-wrap; overflow-wrap: anywhere; }
    .tg { color: #e06c75; font-weight: 700; }
    .at { color: #98c379; }
    .st { color: #e5c07b; }
    .cm { color: var(--faint); font-style: italic; }
    :root[data-theme="light-green"] .tg, :root[data-theme="white"] .tg, :root[data-theme="ocean"] .tg, :root[data-theme="rose"] .tg, :root[data-theme="rainbow"] .tg { color: #b3123f; }
    :root[data-theme="light-green"] .at, :root[data-theme="white"] .at, :root[data-theme="ocean"] .at, :root[data-theme="rose"] .at, :root[data-theme="rainbow"] .at { color: #2e7d32; }
    :root[data-theme="light-green"] .st, :root[data-theme="white"] .st, :root[data-theme="ocean"] .st, :root[data-theme="rose"] .st, :root[data-theme="rainbow"] .st { color: #a16207; }
    .empty { padding: 22px; color: var(--muted); font-size: 12px; line-height: 1.7; text-align: center; }
    .console-out { flex: 1; min-height: 0; overflow: auto; padding: 8px 12px; background: var(--code-bg); font: 11px ui-monospace, Consolas, monospace; }
    .centry { padding: 3px 0; border-bottom: 1px solid var(--line); white-space: pre-wrap; overflow-wrap: anywhere; color: var(--fg); }
    .centry .lvl { display: inline-block; min-width: 44px; color: var(--faint); font-size: 10px; font-weight: 700; text-transform: uppercase; }
    .centry.warn { color: #d97706; }
    .centry.error { color: #dc2626; }
    .centry.eval { color: var(--accent); }
    .eval-row { flex: none; display: flex; gap: 7px; padding: 8px 10px; border-top: 1px solid var(--border); background: var(--surface); }
    .eval-row .prompt { color: var(--accent); font: 700 12px ui-monospace, Consolas, monospace; line-height: 29px; }
    .eval-row input { flex: 1; min-width: 0; height: 29px; padding: 0 10px; border: 1px solid var(--border); border-radius: 7px; outline: 0; background: var(--raised); font: 11px ui-monospace, Consolas, monospace; }
    .eval-row input:focus { border-color: var(--accent); }
    table { width: 100%; border-collapse: collapse; font-size: 11px; }
    th { position: sticky; top: 0; background: var(--surface); color: var(--muted); text-align: left; padding: 7px 10px; border-bottom: 1px solid var(--border); font-size: 10px; text-transform: uppercase; letter-spacing: .8px; }
    td { padding: 6px 10px; border-bottom: 1px solid var(--line); vertical-align: top; }
    td.url { overflow-wrap: anywhere; color: var(--muted); font: 10px ui-monospace, Consolas, monospace; }
    .kind { display: inline-block; padding: 1px 7px; border: 1px solid var(--border); border-radius: 20px; background: var(--badge); font-size: 10px; font-weight: 650; }
    .viewbtn { height: 24px; padding: 0 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--raised); font-size: 10px; font-weight: 650; white-space: nowrap; }
    .viewbtn:hover { background: var(--hover); }
    .plugin-list { flex: 1; min-height: 0; overflow: auto; padding: 10px; display: flex; flex-direction: column; gap: 7px; }
    .plugin { display: flex; gap: 10px; padding: 10px 12px; border: 1px solid var(--border); border-radius: 11px; background: var(--raised); cursor: pointer; text-align: left; width: 100%; }
    .plugin.selected { border-color: var(--accent); box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 25%, transparent); }
    .plugin .pname { font-size: 12px; font-weight: 700; }
    .plugin .pdesc { color: var(--muted); font-size: 11px; margin-top: 2px; line-height: 1.5; }
    .plugin .ppath { color: var(--faint); font: 10px ui-monospace, Consolas, monospace; margin-top: 4px; overflow-wrap: anywhere; }
    .pstatus { flex: none; align-self: flex-start; padding: 2px 8px; border-radius: 20px; font-size: 10px; font-weight: 700; background: var(--badge); color: var(--accent); border: 1px solid var(--border); }
    .pstatus.bad { color: #dc2626; }
    .plugin-cmd { flex: none; padding: 9px 10px; border-top: 1px solid var(--border); background: var(--surface); }
    .plugin-cmd textarea { width: 100%; height: 44px; resize: vertical; padding: 7px 9px; border: 1px solid var(--border); border-radius: 8px; outline: 0; background: var(--raised); font: 11px ui-monospace, Consolas, monospace; }
    .plugin-cmd textarea:focus { border-color: var(--accent); }
    .cmd-row { display: flex; align-items: center; gap: 7px; margin-top: 7px; }
    .hint { color: var(--faint); font-size: 10px; line-height: 1.55; }
    #plugin-response { margin: 7px 0 0; padding: 8px 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--code-bg); font: 11px ui-monospace, Consolas, monospace; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 90px; overflow: auto; display: none; }
    footer { flex: none; min-height: 24px; display: flex; align-items: center; gap: 8px; padding: 3px 12px; border-top: 1px solid var(--border); background: var(--surface); color: var(--muted); font-size: 10px; }
    footer .status { min-width: 0; flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
    kbd { padding: 1px 5px; border: 1px solid var(--border); border-radius: 4px; background: var(--raised); font: 10px "Segoe UI", sans-serif; }
    @keyframes dock-in { from { opacity:0; transform:translateY(6px); } }
    .pane.visible { animation: dock-in .22s ease both; }
    button { transition: background .15s, color .15s, transform .1s; }
    button:active { transform: scale(.95); }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
  </style>
</head>
<body>
  <header>
    <span class="brand">DEVTOOLS</span>
    <button class="dtab active" data-tab="source">Source</button>
    <button class="dtab" data-tab="console">Console</button>
    <button class="dtab" data-tab="resources">Resources</button>
    <button class="dtab" data-tab="plugins">Plugins (DLLs)</button>
    <div class="hgroup">
      <button class="hbtn" id="refresh" title="Re-read the current page">Refresh</button>
      <button class="hbtn" id="native" title="Open the built-in WebView2 inspector">Native inspector</button>
      <button class="close" id="close" title="Close DevTools (F12)" aria-label="Close DevTools">×</button>
    </div>
  </header>
  <main>
    <section class="pane visible" id="pane-source">
      <div class="toolbar">
        <span class="meta" id="source-meta"><b>Source</b> — refresh to read the page HTML</span>
        <input class="search" id="source-search" type="search" placeholder="Filter lines…" aria-label="Filter source lines">
        <label class="check"><input type="checkbox" id="source-wrap"> Wrap</label>
        <button class="tbtn" id="copy-html">Copy HTML</button>
        <button class="tbtn" id="save-html">Save .html</button>
      </div>
      <div class="scroll" id="source-view"><div class="empty">No page source yet. Open DevTools on a page and it will show the page&apos;s HTML here — the same “view source”, plus line numbers and search.<br>Press <kbd>F12</kbd> anywhere to toggle this panel.</div></div>
    </section>
    <section class="pane" id="pane-console">
      <div class="toolbar">
        <span class="meta"><b>Console</b> — messages captured from the page since it loaded</span>
        <button class="tbtn" id="clear-console">Clear</button>
      </div>
      <div class="console-out" id="console-out"></div>
      <form class="eval-row" id="eval-form">
        <span class="prompt">&gt;</span>
        <input id="eval-input" type="text" spellcheck="false" autocomplete="off" placeholder="Type JavaScript to run in the page, then press Enter" aria-label="Evaluate JavaScript in the page">
        <button class="tbtn" type="submit">Run</button>
      </form>
    </section>
    <section class="pane" id="pane-resources">
      <div class="toolbar">
        <span class="meta"><b>Resources</b> — scripts, stylesheets and images the page loaded. “View code” loads text resources into the Source tab.</span>
      </div>
      <div class="scroll" id="resources-view"><div class="empty">Refresh the page data to list its resources.</div></div>
    </section>
    <section class="pane" id="pane-plugins">
      <div class="toolbar">
        <span class="meta" id="plugin-dirs"><b>DLL plugins</b></span>
        <button class="tbtn" id="rescan-plugins">Rescan folders</button>
      </div>
      <div class="plugin-list" id="plugin-list"></div>
      <div class="plugin-cmd">
        <textarea id="plugin-input" spellcheck="false" aria-label="Plugin command JSON">{ "command": "ping" }</textarea>
        <div class="cmd-row">
          <button class="tbtn" id="plugin-send">Send command</button>
          <span class="hint">Calls the selected plugin&apos;s <code>acidify_plugin_command</code> export. Only load DLLs you trust — they run inside Acidify.</span>
        </div>
        <pre id="plugin-response"></pre>
      </div>
    </section>
  </main>
  <footer><span class="status" id="status">DevTools ready</span><span><kbd>F12</kbd> or <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> toggles this panel</span></footer>
  <script>
    function send(action, value = '') { window.ipc.postMessage(JSON.stringify({ action, value })); }
    let pageData = null;
    let sourceOverride = null;
    let pluginsState = { dirs: [], plugins: [] };
    let selectedPluginPath = '';
    let sourceFilter = '';

    const $ = id => document.getElementById(id);
    function setStatus(text) { $('status').textContent = text; }
    window.setDevtoolsStatus = setStatus;
    window.setDevtoolsTheme = theme => { document.documentElement.dataset.theme = theme; };

    // --- tabs ---
    function showTab(name) {
      document.querySelectorAll('.dtab').forEach(btn => btn.classList.toggle('active', btn.dataset.tab === name));
      document.querySelectorAll('.pane').forEach(pane => pane.classList.toggle('visible', pane.id === 'pane-' + name));
    }
    document.querySelectorAll('.dtab').forEach(btn => btn.onclick = () => showTab(btn.dataset.tab));

    // --- source ---
    function escapeHtml(text) {
      return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
    }
    function highlight(line) {
      let html = escapeHtml(line);
      html = html.replace(/(&lt;!--[\s\S]*?--&gt;)/g, '<span class="cm">$1</span>');
      html = html.replace(/(&lt;\/?)([a-zA-Z][\w-]*)/g, '$1<span class="tg">$2</span>');
      html = html.replace(/([\w-]+)=(&quot;[^&]*?&quot;|&apos;.*?&apos;|'[^']*'|[^\s"'&lt;&gt;]+)/g, '<span class="at">$1</span>=<span class="st">$2</span>');
      return html || ' ';
    }
    function sourceText() {
      if (sourceOverride) return sourceOverride.text;
      return pageData && pageData.html ? pageData.html : '';
    }
    function renderSource() {
      const view = $('source-view');
      const text = sourceText();
      const meta = $('source-meta');
      const label = sourceOverride ? sourceOverride.label : (pageData ? pageData.url || pageData.title || 'Page' : '');
      if (!text) {
        view.innerHTML = '<div class="empty">Nothing to show yet — open a page, then press Refresh.</div>';
        meta.innerHTML = '';
        return;
      }
      const labelEl = document.createElement('b'); labelEl.textContent = 'Source';
      meta.replaceChildren(labelEl, document.createTextNode(' — ' + label));
      const allLines = text.split('\n');
      const needle = sourceFilter.toLowerCase();
      const rows = [];
      allLines.forEach((line, index) => {
        if (!needle || line.toLowerCase().includes(needle)) rows.push([index + 1, line]);
      });
      const shown = rows.slice(0, 12000);
      view.replaceChildren();
      const fragment = document.createDocumentFragment();
      shown.forEach(([number, line]) => {
        const row = document.createElement('div'); row.className = 'srcline';
        const no = document.createElement('span'); no.className = 'no'; no.textContent = number;
        const code = document.createElement('code'); code.innerHTML = highlight(line);
        row.append(no, code); fragment.append(row);
      });
      view.append(fragment);
      view.scrollTop = 0;
      let stats = allLines.length + ' lines · ' + text.length.toLocaleString() + ' chars';
      if (sourceFilter) stats += ' · ' + rows.length + ' matching';
      if (rows.length > shown.length) stats += ' · showing first ' + shown.length;
      if (pageData && pageData.truncated && !sourceOverride) stats += ' · truncated at 1.5 MB';
      setStatus(stats);
    }
    $('source-search').addEventListener('input', event => { sourceFilter = event.target.value; renderSource(); });
    $('source-wrap').addEventListener('change', event => { $('source-view').classList.toggle('wrap', event.target.checked); });
    $('copy-html').onclick = async () => {
      const text = sourceText();
      if (!text) { setStatus('No source to copy yet.'); return; }
      try {
        await navigator.clipboard.writeText(text);
        setStatus('Copied ' + text.length.toLocaleString() + ' chars of HTML to the clipboard.');
      } catch (error) {
        const area = document.createElement('textarea');
        area.value = text; document.body.append(area); area.select();
        try { document.execCommand('copy'); setStatus('Copied HTML to the clipboard.'); }
        catch (e) { setStatus('Copy failed: ' + e); }
        area.remove();
      }
    };
    $('save-html').onclick = () => {
      if (!sourceText()) { setStatus('Load a page first — there is no source to save.'); return; }
      send('devtools-save');
    };

    // --- console ---
    function consoleEntry(entry) {
      const div = document.createElement('div');
      div.className = 'centry' + (entry.level && entry.level !== 'log' ? ' ' + entry.level : '');
      const lvl = document.createElement('span'); lvl.className = 'lvl'; lvl.textContent = entry.level || 'log';
      const body = document.createElement('span'); body.textContent = entry.text || '';
      div.append(lvl, body);
      return div;
    }
    function renderConsole() {
      const out = $('console-out');
      out.replaceChildren();
      const entries = (pageData && pageData.console) || [];
      if (!entries.length) {
        const empty = document.createElement('div'); empty.className = 'empty';
        empty.textContent = 'No console messages captured yet. Run something below, or refresh after the page logs.';
        out.append(empty); return;
      }
      entries.forEach(entry => out.append(consoleEntry(entry)));
      out.scrollTop = out.scrollHeight;
    }
    window.appendEvalResult = result => {
      const out = $('console-out');
      const empty = out.querySelector('.empty');
      if (empty) empty.remove();
      const text = '> ' + (result.input || '') + '\n' + (result.value || '');
      out.append(consoleEntry({ level: result.ok ? 'eval' : 'error', text }));
      out.scrollTop = out.scrollHeight;
    };
    $('clear-console').onclick = () => { send('devtools-clear-console'); setStatus('Console cleared.'); };
    $('eval-form').addEventListener('submit', event => {
      event.preventDefault();
      const input = $('eval-input');
      const code = input.value.trim();
      if (!code) return;
      input.value = '';
      send('devtools-eval', code);
      setStatus('Running in page: ' + code);
    });

    // --- resources ---
    function renderResources() {
      const view = $('resources-view');
      view.replaceChildren();
      const resources = (pageData && pageData.resources) || [];
      if (!resources.length) {
        view.innerHTML = '<div class="empty">No resources recorded for this page yet.</div>';
        return;
      }
      const table = document.createElement('table');
      const head = document.createElement('tr');
      ['Type', 'URL', ''].forEach(text => { const th = document.createElement('th'); th.textContent = text; head.append(th); });
      const thead = document.createElement('thead'); thead.append(head); table.append(thead);
      const tbody = document.createElement('tbody');
      resources.forEach(resource => {
        const tr = document.createElement('tr');
        const kindCell = document.createElement('td');
        const kind = document.createElement('span'); kind.className = 'kind'; kind.textContent = resource.kind || 'resource';
        kindCell.append(kind);
        const urlCell = document.createElement('td'); urlCell.className = 'url'; urlCell.textContent = resource.url;
        const actionCell = document.createElement('td');
        const button = document.createElement('button'); button.className = 'viewbtn'; button.textContent = 'View code';
        button.onclick = () => fetchSource(resource.url);
        actionCell.append(button);
        tr.append(kindCell, urlCell, actionCell); tbody.append(tr);
      });
      table.append(tbody); view.append(table);
    }
    async function fetchSource(url) {
      setStatus('Loading ' + url + ' …');
      try {
        const response = await fetch(url);
        if (!response.ok) throw new Error('HTTP ' + response.status);
        const text = await response.text();
        sourceOverride = { label: url, text: text.slice(0, 1500000) };
        showTab('source');
        renderSource();
        setStatus('Showing source of ' + url + ' (' + text.length.toLocaleString() + ' chars). The site may block cross-origin reads (CORS).');
      } catch (error) {
        setStatus('Could not load ' + url + ': ' + error + ' (the site may block cross-origin reads).');
      }
    }

    // --- plugins (DLLs) ---
    window.updatePlugins = state => {
      pluginsState = state || { dirs: [], plugins: [] };
      $('plugin-dirs').innerHTML = '<b>DLL plugins</b> — drop <code>.dll</code> files in: ' + (pluginsState.dirs || []).map(escapeHtml).join(' · ');
      const list = $('plugin-list');
      list.replaceChildren();
      if (!pluginsState.plugins.length) {
        const empty = document.createElement('div'); empty.className = 'empty';
        empty.textContent = 'No DLL plugins found yet. Put a plugin .dll in one of the folders above (see dlls/README.md), then press “Rescan folders”. A sample plugin ships in dlls\\acidify_sample_plugin.dll.';
        list.append(empty);
        selectedPluginPath = '';
        return;
      }
      if (!pluginsState.plugins.some(p => p.path === selectedPluginPath)) {
        const first = pluginsState.plugins.find(p => p.has_command) || pluginsState.plugins[0];
        selectedPluginPath = first.path;
      }
      pluginsState.plugins.forEach(plugin => {
        const card = document.createElement('button');
        card.className = 'plugin' + (plugin.path === selectedPluginPath ? ' selected' : '');
        const text = document.createElement('span'); text.style.flex = '1'; text.style.minWidth = '0';
        const name = document.createElement('div'); name.className = 'pname';
        name.textContent = plugin.name + (plugin.version ? '  v' + plugin.version : '');
        const desc = document.createElement('div'); desc.className = 'pdesc';
        desc.textContent = plugin.description || plugin.file || '';
        const path = document.createElement('div'); path.className = 'ppath'; path.textContent = plugin.path;
        text.append(name, desc, path);
        const status = document.createElement('span');
        status.className = 'pstatus' + (plugin.error ? ' bad' : '');
        status.textContent = plugin.status;
        card.append(text, status);
        card.onclick = () => { selectedPluginPath = plugin.path; window.updatePlugins(pluginsState); };
        list.append(card);
      });
    };
    window.updatePluginResult = result => {
      const pre = $('plugin-response');
      pre.style.display = 'block';
      pre.textContent = result.ok ? result.result : 'Error: ' + result.error;
      setStatus(result.ok ? 'Plugin replied.' : 'Plugin error: ' + result.error);
    };
    $('rescan-plugins').onclick = () => { send('devtools-rescan-plugins'); setStatus('Rescanning plugin folders…'); };
    $('plugin-send').onclick = () => {
      if (!selectedPluginPath) { setStatus('Select a plugin first.'); return; }
      send('devtools-plugin-command', JSON.stringify({ path: selectedPluginPath, input: $('plugin-input').value }));
      setStatus('Sent command to the selected plugin.');
    };

    // --- page data from Rust ---
    window.updateDevtoolsData = state => {
      const previousUrl = pageData ? pageData.url : null;
      pageData = state || {};
      if (pageData.theme) window.setDevtoolsTheme(pageData.theme);
      if (previousUrl !== null && previousUrl !== pageData.url) sourceOverride = null;
      if (sourceOverride && previousUrl !== pageData.url) sourceOverride = null;
      renderSource();
      renderConsole();
      renderResources();
      if (pageData.error) setStatus('Could not read this page: ' + pageData.error);
    };

    // --- header actions ---
    $('refresh').onclick = () => { sourceOverride = null; send('devtools-refresh'); setStatus('Re-reading the current page…'); };
    $('native').onclick = () => { send('devtools-open-native'); setStatus('Native WebView2 inspector opened for the current tab.'); };
    $('close').onclick = () => send('toggle-devtools');
    window.addEventListener('keydown', event => {
      if (event.key === 'F11') { event.preventDefault(); send('toggle-fullscreen'); return; }
      const isDevtoolsKey = event.key === 'F12' || (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'i');
      if (isDevtoolsKey) { event.preventDefault(); send('toggle-devtools'); }
    }, true);
  </script>
</body>
</html>"##;
