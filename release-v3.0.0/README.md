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

## Run

Install Rust and the Microsoft Edge WebView2 Runtime, then run:

```powershell
cargo run --release
```

The browser needs an internet connection to open websites. Bookmarks and history are saved in `%APPDATA%\AcidifyBrowser\browser-data.json`; theme, tab, search engine, and proxy settings are saved in `%APPDATA%\AcidifyBrowser\browser-settings.json`. The default setting keeps inactive tabs awake. Proxy sign-in details are not supported.
