# Acidify Browser

Acidify Browser is a small desktop web browser built in Rust. It uses the system web view to display sites, with an Acidify toolbar for everyday browsing.

## Features

- Search or enter a web address, with DuckDuckGo, Startpage, Brave Search, and Yahoo choices
- Open local `.html` and `.htm` files from the vertical bar
- Type `acidify.help` in the address bar for the built-in help page
- An Acidify start page with its own search box, opened in new tabs
- A vertical shortcut bar for Home, bookmarks, history, settings, and new tabs
- Back, forward, and refresh buttons
- Download files from websites and show a notice when each download finishes
- Press `F11` to switch between windowed and borderless fullscreen; the Acidify toolbar stays available
- Connection error pages with a warning image and a suggested address for common website typos
- Multiple tabs, with an option to pause audio and video in tabs you switch away from
- Save bookmarks and open them from the favorites row
- A bookmarks and history panel
- First-launch setup for choosing a theme and tab behavior, with a **Use default settings** button
- Light green (default), Acid green, Fire orange & red, black, white, animated Rainbow, Ocean blue, Violet night, Sunset, and Rose themes, changeable later in Settings
- DevTools dock (`F12` or `Ctrl+Shift+I`, or the DevTools button): Source tab showing the page's HTML with line numbers, search, copy, and save-as-`.html`; a Console tab with captured page messages and a `>` prompt that runs JavaScript in the page; a Resources tab listing scripts, stylesheets, and images (text resources can be loaded into Source); plus a button for the native WebView2 inspector
- Native DLL plugins: drop `.dll` files into the `dlls` folder next to the executable (or `%APPDATA%\AcidifyBrowser\dlls`) and manage/command them from DevTools → Plugins (DLLs). A sample plugin DLL is included; only load DLLs you trust
- Optional HTTP CONNECT or SOCKS5 proxy, configured by server and port in Settings
- Keyboard shortcuts: `Ctrl+L` for the address bar, `Ctrl+T` for a new tab, `Ctrl+W` to close a tab, `Ctrl+R` to refresh, `F12` / `Ctrl+Shift+I` for DevTools, and `Alt+Left` / `Alt+Right` to move through pages
- Bookmarks and browsing history saved between launches

## Run

Install Rust and the Microsoft Edge WebView2 Runtime, then run:

```powershell
cargo run --release
```

The browser needs an internet connection to open websites. Bookmarks and history are saved in `%APPDATA%\AcidifyBrowser\browser-data.json`; theme, tab, search engine, and proxy settings are saved in `%APPDATA%\AcidifyBrowser\browser-settings.json`. The default setting keeps inactive tabs awake. Proxy sign-in details are not supported.
