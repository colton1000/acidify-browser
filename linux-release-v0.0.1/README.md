# Acidify Browser

Acidify Browser is a small desktop web browser built in Rust. It uses the system web view to display sites, with an Acidify toolbar for everyday browsing.

## Features

- Search or enter a web address, with DuckDuckGo, Startpage, Brave Search, and Yahoo choices
- Open local `.html` and `.htm` files from the vertical bar
- Type `acidify.help` in the address bar for the built-in help page
- An Acidify start page with its own search box, opened in new tabs
- A vertical shortcut bar for Home, bookmarks, history, settings, and new tabs
- Back, forward, and refresh buttons
- Multiple tabs, with an option to pause audio and video in tabs you switch away from
- Save bookmarks and open them from the favorites row
- A bookmarks and history panel
- First-launch setup for choosing a theme and tab behavior, with a **Use default settings** button
- Light green (default), Acid green, Fire orange & red, black, and white themes, changeable later in Settings
- Optional HTTP CONNECT or SOCKS5 proxy, configured by server and port in Settings
- Keyboard shortcuts: `Ctrl+L` for the address bar, `Ctrl+R` to refresh, and `Alt+Left` / `Alt+Right` to move through pages
- Bookmarks and browsing history saved between launches

## Build on Linux

Acidify uses the system WebKitGTK 4.1 web engine on Linux. On Debian or Ubuntu, install the build tools and WebKitGTK development files:

```bash
sudo apt update
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev
```

Install Rust 1.92 or newer, then build the x86_64 Linux executable:

```bash
./build-linux.sh
./dist/acidify-browser
```

The executable is written to `dist/acidify-browser`. The script accepts an optional Rust target triple, for example `./build-linux.sh aarch64-unknown-linux-gnu` when the matching Linux libraries and Rust target are installed. You can also build directly with `cargo build --release --target x86_64-unknown-linux-gnu`.

The executable uses the system's WebKitGTK at runtime, so Linux machines that run it need the WebKitGTK 4.1 runtime and a desktop session. Its app data is saved to `$XDG_DATA_HOME/acidify-browser` when `XDG_DATA_HOME` is set, or `~/.local/share/acidify-browser` otherwise. The logo is embedded in the executable.

## Build on Windows

Install Rust and the Microsoft Edge WebView2 Runtime, then run:

```powershell
cargo run --release
```

On Windows, bookmarks and history are saved in `%APPDATA%\AcidifyBrowser\browser-data.json`; theme, tab, search engine, and proxy settings are saved in `%APPDATA%\AcidifyBrowser\browser-settings.json`. The default setting keeps inactive tabs awake. Proxy sign-in details are not supported.

The browser needs an internet connection to open websites.
