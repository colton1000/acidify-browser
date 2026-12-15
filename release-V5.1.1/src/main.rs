use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    fs,
    path::Path,
    path::PathBuf,
    sync::OnceLock,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{ElementState, Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    keyboard::KeyCode,
    window::{Fullscreen, Window, WindowBuilder},
};
use url::Url;
use wry::{
    NewWindowResponse, PageLoadEvent, ProxyConfig, ProxyEndpoint, Rect, WebContext, WebView,
    WebViewBuilder,
};

mod devtools;
mod plugins;

const DEFAULT_SEARCH_PROVIDER: &str = "duckduckgo";
const TOOLBAR_HEIGHT: u32 = 184;
const SIDEBAR_WIDTH: u32 = 352;
const VERTICAL_BAR_WIDTH: u32 = 58;
const DEVTOOLS_HEIGHT: f64 = 300.0;

#[derive(Debug, Deserialize)]
struct UiMessage {
    action: String,
    #[serde(default)]
    value: String,
}

enum UserEvent {
    Ui(UiMessage),
    PageLoaded {
        tab_id: u32,
        url: String,
    },
    PageContentReady {
        tab_id: u32,
        url: String,
        title: String,
        text: String,
    },
    PageTitle {
        tab_id: u32,
        title: String,
    },
    DownloadStarted {
        name: String,
    },
    DownloadCompleted {
        url: String,
        path: Option<PathBuf>,
        succeeded: bool,
    },
    DevToolsPageData {
        tab_id: u32,
        payload: String,
    },
    DevToolsEvalResult {
        payload: String,
    },
}

/// Latest page source read for the DevTools panel, cached in Rust so the
/// "Save .html" button can write it without trusting panel-supplied text.
#[derive(Default)]
struct DevToolsCache {
    html: Option<String>,
    url: String,
    title: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct BrowserSettings {
    theme: String,
    sleep_inactive_tabs: bool,
    search_provider: String,
    proxy_enabled: bool,
    proxy_type: String,
    proxy_host: String,
    proxy_port: String,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            theme: "light-green".into(),
            sleep_inactive_tabs: false,
            search_provider: DEFAULT_SEARCH_PROVIDER.into(),
            proxy_enabled: false,
            proxy_type: "http".into(),
            proxy_host: String::new(),
            proxy_port: String::new(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct BrowserData {
    #[serde(default)]
    bookmarks: Vec<Bookmark>,
    #[serde(default)]
    history: Vec<Visit>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Bookmark {
    title: String,
    url: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Visit {
    title: String,
    url: String,
    visited_at: u64,
}

#[derive(Default, Deserialize)]
struct PageInspection {
    title: String,
    text: String,
}

struct BrowserTab {
    id: u32,
    title: String,
    url: String,
    failed_url: Option<String>,
    view: WebView,
}

#[derive(Serialize)]
struct TabButtonState {
    id: u32,
    title: String,
    active: bool,
}

#[derive(Serialize)]
struct ChromeState<'a> {
    url: &'a str,
    is_bookmarked: bool,
    can_go_back: bool,
    can_go_forward: bool,
    bookmarks: &'a [Bookmark],
    tabs: Vec<TabButtonState>,
    active_tab: u32,
    theme: &'a str,
    search_provider: &'a str,
    devtools_open: bool,
}

#[derive(Serialize)]
struct PanelState<'a> {
    mode: &'a str,
    bookmarks: &'a [Bookmark],
    history: &'a [Visit],
    theme: &'a str,
    sleep_inactive_tabs: bool,
    search_provider: &'a str,
    proxy_enabled: bool,
    proxy_type: &'a str,
    proxy_host: &'a str,
    proxy_port: &'a str,
}

fn main() {
    plugins::register_dll_search_dirs();
    let mut loaded_plugins = plugins::scan_plugins();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Acidify Browser")
        .with_inner_size(LogicalSize::new(1260.0, 820.0))
        .with_min_inner_size(LogicalSize::new(760.0, 540.0))
        .build(&event_loop)
        .expect("Could not create the Acidify Browser window");

    let bounds = window.inner_size().to_logical::<f64>(window.scale_factor());
    let mut data = load_data();
    let loaded_settings = load_settings();
    let first_run = loaded_settings.is_none();
    let mut settings = loaded_settings.unwrap_or_default();
    settings.theme = normalize_theme(&settings.theme).to_string();
    settings.search_provider = normalize_search_provider(&settings.search_provider).to_string();
    settings.proxy_type = normalize_proxy_type(&settings.proxy_type).to_string();
    let mut current_url = String::new();
    let mut active_tab_id = 1;
    let mut next_tab_id: u32 = 2;
    let mut panel_mode: Option<String> = None;
    let mut fullscreen = false;
    let mut setup_visible = first_run;
    let mut last_fullscreen_toggle: Option<Instant> = None;
    let mut devtools_open = false;
    let mut last_devtools_toggle: Option<Instant> = None;
    let mut devtools_cache = DevToolsCache::default();

    let webview_dir = app_data_dir().join("webview-profile");
    let _ = fs::create_dir_all(&webview_dir);
    let mut web_context = WebContext::new(Some(webview_dir));
    let browser = make_browser_view(
        &window,
        &mut web_context,
        proxy.clone(),
        1,
        bounds,
        &settings,
    );
    let mut tabs = vec![BrowserTab {
        id: 1,
        title: "Acidify Home".into(),
        url: String::new(),
        failed_url: None,
        view: browser,
    }];

    let panel = WebViewBuilder::new()
        .with_html(PANEL_HTML)
        .with_bounds(panel_bounds(bounds, false))
        .with_ipc_handler(ipc_handler(proxy.clone()))
        .build_as_child(&window)
        .expect("Could not start the bookmarks and history panel");
    let _ = panel.set_visible(false);

    let rail_html = RAIL_HTML
        .replace("__LOGO_DATA_URI__", logo_data_uri())
        .replace("__THEME__", &settings.theme);
    let rail = WebViewBuilder::new()
        .with_html(rail_html)
        .with_bounds(rail_bounds(bounds))
        .with_ipc_handler(ipc_handler(proxy.clone()))
        .build_as_child(&window)
        .expect("Could not start the browser side bar");

    let chrome_html = CHROME_HTML
        .replace("__LOGO_DATA_URI__", logo_data_uri())
        .replace("__THEME__", &settings.theme);
    let chrome = WebViewBuilder::new()
        .with_html(chrome_html)
        .with_bounds(toolbar_bounds(bounds))
        .with_ipc_handler(ipc_handler(proxy.clone()))
        .build_as_child(&window)
        .expect("Could not start the browser toolbar");

    let setup_html = SETUP_HTML.replace("__LOGO_DATA_URI__", logo_data_uri());
    let setup = WebViewBuilder::new()
        .with_html(setup_html)
        .with_bounds(window_bounds(bounds))
        .with_ipc_handler(ipc_handler(proxy.clone()))
        .build_as_child(&window)
        .expect("Could not start first-launch setup");
    let _ = setup.set_visible(first_run);

    let devtools_html = devtools::DEVTOOLS_HTML.replace("__THEME__", &settings.theme);
    let devtools_view = WebViewBuilder::new()
        .with_html(devtools_html)
        .with_bounds(devtools_bounds(bounds))
        .with_ipc_handler(ipc_handler(proxy.clone()))
        .build_as_child(&window)
        .expect("Could not start DevTools");
    let _ = devtools_view.set_visible(false);
    send_plugins_state(&devtools_view, &loaded_plugins);

    update_views(
        &chrome,
        &panel,
        &rail,
        &tabs,
        active_tab_id,
        &data,
        &settings,
        &current_url,
        None,
        &devtools_view,
        devtools_open,
    );

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(UserEvent::PageLoaded { tab_id, url }) => {
                if is_browsable_url(&url) {
                    if let Some(tab) = tabs.iter().find(|tab| tab.id == tab_id) {
                        let inspect_proxy = proxy.clone();
                        let inspect_url = url.clone();
                        let _ = tab.view.evaluate_script_with_callback(
                            "({ title: document.title || '', text: (document.body?.innerText || '').slice(0, 6000) })",
                            move |result| {
                                let inspection = parse_page_inspection(&result).unwrap_or_default();
                                let _ = inspect_proxy.send_event(UserEvent::PageContentReady {
                                    tab_id,
                                    url: inspect_url.clone(),
                                    title: inspection.title,
                                    text: inspection.text,
                                });
                            },
                        );
                    }
                }
                if devtools_open && tab_id == active_tab_id {
                    refresh_devtools(&tabs, active_tab_id, &proxy);
                }
            }
            Event::UserEvent(UserEvent::DevToolsPageData { tab_id, payload }) => {
                if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&payload) {
                    if let Some(html) = value.get("html").and_then(serde_json::Value::as_str) {
                        devtools_cache.html = Some(html.to_string());
                    }
                    devtools_cache.url = value
                        .get("url")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    devtools_cache.title = value
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(object) = value.as_object_mut() {
                        object.insert(
                            "theme".into(),
                            serde_json::Value::String(settings.theme.clone()),
                        );
                    }
                    if devtools_open && tab_id == active_tab_id {
                        let _ = devtools_view
                            .evaluate_script(&format!("window.updateDevtoolsData({value});"));
                    }
                }
            }
            Event::UserEvent(UserEvent::DevToolsEvalResult { payload }) => {
                if devtools_open {
                    let _ = devtools_view
                        .evaluate_script(&format!("window.appendEvalResult({payload});"));
                }
            }
            Event::UserEvent(UserEvent::PageContentReady { tab_id, url, title, text }) => {
                if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    let live_url = tab.view.url().unwrap_or_default();
                    let loaded_text = format!("{title}\n{text}");
                    let is_live = same_page_url(&live_url, &url);
                    let is_redirect =
                        !is_live && !live_url.is_empty() && same_page_url(&tab.url, &url);
                    if is_live && is_web_url(&url) && page_has_connection_error(&loaded_text) {
                        tab.url = url.clone();
                        tab.failed_url = Some(url.clone());
                        tab.title = "Connection problem".into();
                        let suggestion = suggested_url(&url);
                        let error_page = connection_error_page_html(
                            &url,
                            suggestion.as_deref(),
                            &settings.theme,
                        );
                        let _ = tab.view.load_html(&error_page);
                        if tab_id == active_tab_id {
                            current_url = url.clone();
                            window.set_title("Connection problem — Acidify Browser");
                        }
                    } else if is_live || is_redirect {
                        let effective_url = if is_redirect { live_url } else { url.clone() };
                        tab.url = effective_url.clone();
                        tab.failed_url = None;
                        let page_title = page_display_title(&title, &effective_url);
                        tab.title = page_title.clone();
                        if tab_id == active_tab_id {
                            current_url = effective_url.clone();
                            window.set_title(&format!("{page_title} — Acidify Browser"));
                        }
                        record_visit(&mut data, &effective_url, &page_title);
                    }
                    update_views(
                        &chrome,
                        &panel,
                        &rail,
                        &tabs,
                        active_tab_id,
                        &data,
                        &settings,
                        &current_url,
                        panel_mode.as_deref(),
                        &devtools_view,
                        devtools_open,
                    );
                }
            }
            Event::UserEvent(UserEvent::DownloadStarted { name }) => {
                show_download_notice(&chrome, &format!("Downloading {name}…"), "started");
            }
            Event::UserEvent(UserEvent::DownloadCompleted { url, path, succeeded }) => {
                let name = path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())
                    .unwrap_or_else(|| url.rsplit('/').next().unwrap_or("file"));
                let (notice, status) = if succeeded {
                    (format!("Download finished: {name}"), "done")
                } else {
                    (format!("Download failed: {name}"), "failed")
                };
                show_download_notice(&chrome, &notice, status);
            }
            Event::UserEvent(UserEvent::PageTitle { tab_id, title }) => {
                let title = title.trim().to_string();
                if !title.is_empty() {
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == tab_id) {
                        tab.title = title.clone();
                        if tab_id == active_tab_id {
                            window.set_title(&format!("{title} — Acidify Browser"));
                        }
                        if let Some(visit) = data.history.iter_mut().find(|visit| visit.url == tab.url) {
                            visit.title = title;
                            save_data(&data);
                        }
                    }
                    update_views(
                        &chrome,
                        &panel,
                        &rail,
                        &tabs,
                        active_tab_id,
                        &data,
                        &settings,
                        &current_url,
                        panel_mode.as_deref(),
                        &devtools_view,
                        devtools_open,
                    );
                }
            }
            Event::UserEvent(UserEvent::Ui(message)) => {
                let action = if message.action == "shortcut" {
                    message.value.as_str()
                } else {
                    message.action.as_str()
                };

                match action {
                    "navigate" => {
                        if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                            if message.value.trim().is_empty() {
                                tab.failed_url = None;
                                let _ = tab.view.load_html(&home_page_html(
                                    &settings.search_provider,
                                    &settings.theme,
                                ));
                                tab.url.clear();
                                tab.title = "Acidify Home".into();
                                current_url.clear();
                                window.set_title("Acidify Home — Acidify Browser");
                            } else {
                                let destination = resolve_address(&message.value, &settings.search_provider);
                                tab.failed_url = None;
                                load_destination(&tab.view, &destination, &settings);
                                tab.url = destination.clone();
                                tab.title = if is_help_address(&destination) {
                                    "Acidify Help".into()
                                } else {
                                    page_title_from_url(&destination)
                                };
                                current_url = destination;
                                if is_help_address(&current_url) {
                                    record_visit(&mut data, &current_url, "Acidify Help");
                                }
                            }
                        }
                    }
                    "home" => {
                        if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                            tab.failed_url = None;
                            let _ = tab.view.load_html(&home_page_html(
                                &settings.search_provider,
                                &settings.theme,
                            ));
                            tab.url.clear();
                            tab.title = "Acidify Home".into();
                            current_url.clear();
                            window.set_title("Acidify Home — Acidify Browser");
                        }
                    }
                    "go-back" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            let _ = tab.view.go_back();
                        }
                    }
                    "go-forward" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            let _ = tab.view.go_forward();
                        }
                    }
                    "refresh" => {
                        if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                            if let Some(failed_url) = tab.failed_url.take() {
                                load_destination(&tab.view, &failed_url, &settings);
                            } else {
                                let _ = tab.view.reload();
                            }
                        }
                    }
                    "bookmark" => {
                        if is_browsable_url(&current_url) {
                            if let Some(index) = data
                                .bookmarks
                                .iter()
                                .position(|item| item.url == current_url)
                            {
                                data.bookmarks.remove(index);
                            } else {
                                let title = tabs
                                    .iter()
                                    .find(|tab| tab.id == active_tab_id)
                                    .map(|tab| tab.title.trim().to_string())
                                    .filter(|title| !title.is_empty())
                                    .unwrap_or_else(|| page_title_from_url(&current_url));
                                data.bookmarks.insert(
                                    0,
                                    Bookmark {
                                        title,
                                        url: current_url.clone(),
                                    },
                                );
                            }
                            save_data(&data);
                        }
                    }
                    "toggle-panel" => {
                        let requested = match message.value.as_str() {
                            "history" => "history",
                            "settings" => "settings",
                            _ => "bookmarks",
                        };
                        panel_mode = if panel_mode.as_deref() == Some(requested) {
                            None
                        } else {
                            Some(requested.to_string())
                        };
                        let _ = panel.set_visible(panel_mode.is_some());
                    }
                    "close-panel" => {
                        panel_mode = None;
                        let _ = panel.set_visible(false);
                    }
                    "open-item" => {
                        let destination = resolve_address(&message.value, &settings.search_provider);
                        if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                            tab.failed_url = None;
                            load_destination(&tab.view, &destination, &settings);
                            tab.url = destination.clone();
                            tab.title = if is_help_address(&destination) {
                                "Acidify Help".into()
                            } else {
                                page_title_from_url(&destination)
                            };
                            current_url = destination;
                            if is_help_address(&current_url) {
                                record_visit(&mut data, &current_url, "Acidify Help");
                            }
                        }
                        panel_mode = None;
                        let _ = panel.set_visible(false);
                    }
                    "new-tab" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            leave_tab(tab, settings.sleep_inactive_tabs);
                        }
                        let id = next_tab_id;
                        next_tab_id = next_tab_id.wrapping_add(1).max(2);
                        let size = window.inner_size().to_logical::<f64>(window.scale_factor());
                        let view = make_browser_view(
                            &window,
                            &mut web_context,
                            proxy.clone(),
                            id,
                            size,
                            &settings,
                        );
                        tabs.push(BrowserTab {
                            id,
                            title: "Acidify Home".into(),
                            url: String::new(),
                            failed_url: None,
                            view,
                        });
                        active_tab_id = id;
                        current_url.clear();
                        panel_mode = None;
                        let _ = panel.set_visible(false);
                        if is_web_url(&message.value) {
                            let destination = message.value.clone();
                            if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                                load_destination(&tab.view, &destination, &settings);
                                tab.url = destination.clone();
                                tab.title = page_title_from_url(&destination);
                                current_url = destination;
                            }
                        } else {
                            window.set_title("Acidify Home — Acidify Browser");
                        }
                    }
                    "switch-tab" => {
                        if let Ok(id) = message.value.parse::<u32>() {
                            if tabs.iter().any(|tab| tab.id == id) {
                                if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                                    leave_tab(tab, settings.sleep_inactive_tabs);
                                }
                                active_tab_id = id;
                                if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                                    let _ = tab.view.set_visible(true);
                                    let _ = tab.view.focus();
                                    current_url = tab.url.clone();
                                    if tab.url.is_empty() {
                                        let _ = tab.view.load_html(&home_page_html(
                                            &settings.search_provider,
                                            &settings.theme,
                                        ));
                                    }
                                    window.set_title(&format!("{} — Acidify Browser", tab.title));
                                }
                                panel_mode = None;
                                let _ = panel.set_visible(false);
                            }
                        }
                    }
                    "close-tab" => {
                        let id = message.value.parse::<u32>().unwrap_or(active_tab_id);
                        if tabs.len() == 1 {
                            if let Some(tab) = tabs.first_mut() {
                                tab.title = "Acidify Home".into();
                                tab.url.clear();
                                tab.failed_url = None;
                                let _ = tab.view.load_html(&home_page_html(
                                    &settings.search_provider,
                                    &settings.theme,
                                ));
                            }
                            current_url.clear();
                            window.set_title("Acidify Home — Acidify Browser");
                        } else if let Some(index) = tabs.iter().position(|tab| tab.id == id) {
                            let was_active = id == active_tab_id;
                            let removed = tabs.remove(index);
                            let _ = removed.view.set_visible(false);
                            if was_active {
                                let next = &tabs[index.min(tabs.len() - 1)];
                                active_tab_id = next.id;
                                current_url = next.url.clone();
                                let _ = next.view.set_visible(true);
                                let _ = next.view.focus();
                                window.set_title(&format!("{} — Acidify Browser", next.title));
                            }
                        }
                    }
                    "save-settings" | "first-run-save" => {
                        if let Ok(mut chosen) = serde_json::from_str::<BrowserSettings>(&message.value) {
                            chosen.theme = normalize_theme(&chosen.theme).to_string();
                            chosen.search_provider =
                                normalize_search_provider(&chosen.search_provider).to_string();
                            chosen.proxy_type = normalize_proxy_type(&chosen.proxy_type).to_string();
                            let proxy_changed = proxy_settings_changed(&settings, &chosen);
                            settings = chosen;
                            save_settings(&settings);
                            if proxy_changed {
                                rebuild_tabs(
                                    &window,
                                    &mut web_context,
                                    proxy.clone(),
                                    &mut tabs,
                                    active_tab_id,
                                    &settings,
                                );
                                current_url = tabs
                                    .iter()
                                    .find(|tab| tab.id == active_tab_id)
                                    .map(|tab| tab.url.clone())
                                    .unwrap_or_default();
                            }
                            if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id && tab.url.is_empty()) {
                                let _ = tab.view.load_html(&home_page_html(
                                    &settings.search_provider,
                                    &settings.theme,
                                ));
                            }
                            if action == "first-run-save" {
                                let _ = setup.set_visible(false);
                                setup_visible = false;
                            }
                                    apply_tab_sleep(&tabs, active_tab_id, settings.sleep_inactive_tabs);
                        }
                    }
                    "use-defaults" => {
                        settings = BrowserSettings::default();
                        save_settings(&settings);
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id && tab.url.is_empty()) {
                            let _ = tab.view.load_html(&home_page_html(
                                &settings.search_provider,
                                &settings.theme,
                            ));
                        }
                        let _ = setup.set_visible(false);
                        setup_visible = false;
                        apply_tab_sleep(&tabs, active_tab_id, settings.sleep_inactive_tabs);
                    }
                    "remove-bookmark" => {
                        data.bookmarks.retain(|item| item.url != message.value);
                        save_data(&data);
                    }
                    "change-theme" => {
                        settings.theme = normalize_theme(&message.value).to_string();
                        save_settings(&settings);
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id && tab.url.is_empty()) {
                            let _ = tab.view.load_html(&home_page_html(
                                &settings.search_provider,
                                &settings.theme,
                            ));
                        }
                    }
                    "change-search-provider" => {
                        settings.search_provider =
                            normalize_search_provider(&message.value).to_string();
                        save_settings(&settings);
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id && tab.url.is_empty()) {
                            let _ = tab.view.load_html(&home_page_html(
                                &settings.search_provider,
                                &settings.theme,
                            ));
                        }
                    }
                    "open-html-file" => {
                        if let Some(path) = open_html_file_dialog() {
                            if let Ok(url) = Url::from_file_path(&path) {
                                let destination = url.to_string();
                                if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == active_tab_id) {
                                    let _ = tab.view.load_url(&destination);
                                    tab.url = destination.clone();
                                    tab.title = path.file_name().and_then(|name| name.to_str()).unwrap_or("HTML file").to_string();
                                    tab.failed_url = None;
                                    current_url = destination;
                                }
                            }
                        }
                    }
                    "toggle-fullscreen" => {
                        if !setup_visible && accept_fullscreen_toggle(&mut last_fullscreen_toggle) {
                            fullscreen = !fullscreen;
                            apply_fullscreen(
                                &window,
                                &chrome,
                                &panel,
                                &rail,
                                &setup,
                                &devtools_view,
                                &tabs,
                                active_tab_id,
                                fullscreen,
                                devtools_open,
                                panel_mode.as_deref(),
                                setup_visible,
                            );
                        }
                    }
                    "toggle-devtools" => {
                        if !setup_visible && accept_toggle(&mut last_devtools_toggle) {
                            devtools_open = !devtools_open;
                            let size =
                                window.inner_size().to_logical::<f64>(window.scale_factor());
                            layout_all(
                                &chrome,
                                &panel,
                                &rail,
                                &setup,
                                &devtools_view,
                                &tabs,
                                size,
                                devtools_open,
                                panel_mode.as_deref(),
                                setup_visible,
                            );
                            if devtools_open {
                                send_plugins_state(&devtools_view, &loaded_plugins);
                                let _ = devtools_view.set_visible(true);
                                let _ = devtools_view.focus();
                                refresh_devtools(&tabs, active_tab_id, &proxy);
                            } else if let Some(tab) =
                                tabs.iter().find(|tab| tab.id == active_tab_id)
                            {
                                let _ = tab.view.focus();
                            }
                        }
                    }
                    "devtools-refresh" => {
                        refresh_devtools(&tabs, active_tab_id, &proxy);
                    }
                    "devtools-eval" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            let eval_proxy = proxy.clone();
                            let code = message.value.clone();
                            let code_json = serde_json::Value::String(code.clone()).to_string();
                            let _ = tab.view.evaluate_script_with_callback(
                                &format!("window.__acidifyEval({code_json});"),
                                move |result| {
                                    let mut value = parse_callback_json(&result)
                                        .unwrap_or(serde_json::Value::Null);
                                    if let Some(object) = value.as_object_mut() {
                                        object.insert(
                                            "input".into(),
                                            serde_json::Value::String(code.clone()),
                                        );
                                    }
                                    let _ = eval_proxy.send_event(UserEvent::DevToolsEvalResult {
                                        payload: value.to_string(),
                                    });
                                },
                            );
                        }
                    }
                    "devtools-clear-console" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            let _ = tab
                                .view
                                .evaluate_script("window.__acidifyConsole = [];");
                        }
                        refresh_devtools(&tabs, active_tab_id, &proxy);
                    }
                    "devtools-open-native" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            tab.view.open_devtools();
                        }
                    }
                    "devtools-close-native" => {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                            tab.view.close_devtools();
                        }
                    }
                    "devtools-save" => {
                        let status = match &devtools_cache.html {
                            Some(html) => {
                                let suggested = suggested_html_filename(
                                    &devtools_cache.url,
                                    &devtools_cache.title,
                                );
                                match devtools::save_html_file_dialog(&suggested) {
                                    Some(path) => match fs::write(&path, html) {
                                        Ok(()) => format!(
                                            "Saved page source to {}",
                                            path.display()
                                        ),
                                        Err(error) => format!("Could not save the file: {error}"),
                                    },
                                    None => "Save cancelled.".into(),
                                }
                            }
                            None => "Load a page first — there is no source to save.".into(),
                        };
                        if let Ok(status_json) =
                            serde_json::to_string(&status)
                        {
                            let _ = devtools_view.evaluate_script(&format!(
                                "window.setDevtoolsStatus({status_json});"
                            ));
                        }
                    }
                    "devtools-rescan-plugins" => {
                        loaded_plugins = plugins::scan_plugins();
                        send_plugins_state(&devtools_view, &loaded_plugins);
                    }
                    "devtools-plugin-command" => {
                        let request =
                            serde_json::from_str::<serde_json::Value>(&message.value)
                                .unwrap_or(serde_json::Value::Null);
                        let path = request
                            .get("path")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let input = request
                            .get("input")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("{}")
                            .to_string();
                        let response =
                            match loaded_plugins.iter().find(|plugin| {
                                plugin.path.to_string_lossy() == path
                            }) {
                                Some(plugin) => match plugins::call_plugin_command(
                                    plugin, &input,
                                ) {
                                    Ok(result) => serde_json::json!({
                                        "ok": true,
                                        "result": result,
                                        "path": path,
                                    }),
                                    Err(error) => serde_json::json!({
                                        "ok": false,
                                        "error": error,
                                        "path": path,
                                    }),
                                },
                                None => serde_json::json!({
                                    "ok": false,
                                    "error": "Selected plugin was not found. Rescan the folders.",
                                    "path": path,
                                }),
                            };
                        let _ = devtools_view.evaluate_script(&format!(
                            "window.updatePluginResult({response});"
                        ));
                    }
                    "focus-address" => {
                        let _ = chrome.focus();
                        let _ = chrome.evaluate_script(
                            "document.getElementById('address').focus(); document.getElementById('address').select();",
                        );
                    }
                    _ => {}
                }

                // Keep every view's bounds in sync after each UI action: tabs
                // may have appeared, the panel may have opened or closed, and
                // the page area must never sit on top of the panel.
                let size = window.inner_size().to_logical::<f64>(window.scale_factor());
                layout_all(
                    &chrome,
                    &panel,
                    &rail,
                    &setup,
                    &devtools_view,
                    &tabs,
                    size,
                    devtools_open,
                    panel_mode.as_deref(),
                    setup_visible,
                );
                if devtools_open
                    && matches!(
                        action,
                        "switch-tab"
                            | "new-tab"
                            | "close-tab"
                            | "navigate"
                            | "open-item"
                            | "home"
                            | "refresh"
                    )
                {
                    refresh_devtools(&tabs, active_tab_id, &proxy);
                }

                update_views(
                    &chrome,
                    &panel,
                    &rail,
                    &tabs,
                    active_tab_id,
                    &data,
                    &settings,
                    &current_url,
                    panel_mode.as_deref(),
                    &devtools_view,
                    devtools_open,
                );
            }
            Event::WindowEvent {
                event: WindowEvent::KeyboardInput { event, .. },
                ..
            } if event.state == ElementState::Pressed
                && event.physical_key == KeyCode::F11
                && !setup_visible
                && accept_fullscreen_toggle(&mut last_fullscreen_toggle) =>
            {
                fullscreen = !fullscreen;
                apply_fullscreen(
                    &window,
                    &chrome,
                    &panel,
                    &rail,
                    &setup,
                    &devtools_view,
                    &tabs,
                    active_tab_id,
                    fullscreen,
                    devtools_open,
                    panel_mode.as_deref(),
                    setup_visible,
                );
            }
            Event::WindowEvent {
                event: WindowEvent::KeyboardInput { event, .. },
                ..
            } if event.state == ElementState::Pressed
                && event.physical_key == KeyCode::F12
                && !setup_visible
                && accept_toggle(&mut last_devtools_toggle) =>
            {
                devtools_open = !devtools_open;
                let size = window.inner_size().to_logical::<f64>(window.scale_factor());
                layout_all(
                    &chrome,
                    &panel,
                    &rail,
                    &setup,
                    &devtools_view,
                    &tabs,
                    size,
                    devtools_open,
                    panel_mode.as_deref(),
                    setup_visible,
                );
                if devtools_open {
                    send_plugins_state(&devtools_view, &loaded_plugins);
                    let _ = devtools_view.set_visible(true);
                    let _ = devtools_view.focus();
                    refresh_devtools(&tabs, active_tab_id, &proxy);
                } else if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab_id) {
                    let _ = tab.view.focus();
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(size),
                ..
            } => {
                let size = size.to_logical::<f64>(window.scale_factor());
                layout_all(
                    &chrome,
                    &panel,
                    &rail,
                    &setup,
                    &devtools_view,
                    &tabs,
                    size,
                    devtools_open,
                    panel_mode.as_deref(),
                    setup_visible,
                );
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

fn make_browser_view(
    window: &Window,
    context: &mut WebContext,
    proxy: EventLoopProxy<UserEvent>,
    tab_id: u32,
    size: LogicalSize<f64>,
    settings: &BrowserSettings,
) -> WebView {
    let load_proxy = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_html(home_page_html(&settings.search_provider, &settings.theme))
        .with_bounds(viewport_bounds(size))
        .with_clipboard(true)
        .with_back_forward_navigation_gestures(true)
        .with_ipc_handler(browser_ipc_handler(proxy.clone()))
        .with_devtools(true)
        .with_initialization_script(format!(
            "{PAGE_SHORTCUTS}\n{}",
            devtools::DEVTOOLS_PAGE_INIT
        ))
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::PageLoaded { tab_id, url });
            }
        })
        .with_document_title_changed_handler({
            let title_proxy = proxy.clone();
            move |title| {
                let _ = title_proxy.send_event(UserEvent::PageTitle { tab_id, title });
            }
        })
        .with_download_started_handler({
            let download_proxy = proxy.clone();
            move |url, path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| url.rsplit('/').next().unwrap_or("file").to_string());
                let _ = download_proxy.send_event(UserEvent::DownloadStarted { name });
                true
            }
        })
        .with_download_completed_handler({
            let download_proxy = proxy.clone();
            move |url, path, succeeded| {
                let _ = download_proxy.send_event(UserEvent::DownloadCompleted {
                    url,
                    path,
                    succeeded,
                });
            }
        })
        .with_new_window_req_handler({
            let popup_proxy = proxy.clone();
            move |url, _| {
                if is_web_url(&url) {
                    let _ = popup_proxy.send_event(UserEvent::Ui(UiMessage {
                        action: "new-tab".into(),
                        value: url,
                    }));
                }
                NewWindowResponse::Deny
            }
        });
    let builder = if let Some(configuration) = proxy_configuration(settings) {
        builder.with_proxy_config(configuration)
    } else {
        builder
    };
    builder
        .build_as_child(window)
        .expect("Could not start a browser tab")
}

fn rebuild_tabs(
    window: &Window,
    context: &mut WebContext,
    proxy: EventLoopProxy<UserEvent>,
    tabs: &mut Vec<BrowserTab>,
    active_tab: u32,
    settings: &BrowserSettings,
) {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let saved_tabs = tabs
        .iter()
        .map(|tab| (tab.id, tab.title.clone(), tab.url.clone()))
        .collect::<Vec<_>>();
    tabs.clear();
    for (id, title, url) in saved_tabs {
        let view = make_browser_view(window, context, proxy.clone(), id, size, settings);
        if is_help_address(&url) {
            let _ = view.load_html(&help_page_html(&settings.theme, &settings.search_provider));
        } else if !url.is_empty() {
            load_destination(&view, &url, settings);
        }
        let _ = view.set_visible(id == active_tab);
        tabs.push(BrowserTab {
            id,
            title,
            failed_url: None,
            url,
            view,
        });
    }
}

fn accept_fullscreen_toggle(last_toggle: &mut Option<Instant>) -> bool {
    accept_toggle(last_toggle)
}

fn accept_toggle(last_toggle: &mut Option<Instant>) -> bool {
    let now = Instant::now();
    if last_toggle
        .is_some_and(|last| now.duration_since(last) < std::time::Duration::from_millis(250))
    {
        return false;
    }
    *last_toggle = Some(now);
    true
}

fn apply_fullscreen(
    window: &Window,
    chrome: &WebView,
    panel: &WebView,
    rail: &WebView,
    setup: &WebView,
    devtools_view: &WebView,
    tabs: &[BrowserTab],
    active_tab: u32,
    fullscreen: bool,
    devtools_open: bool,
    panel_mode: Option<&str>,
    setup_visible: bool,
) {
    if fullscreen {
        window.set_fullscreen(Some(Fullscreen::Borderless(window.current_monitor())));
    } else {
        window.set_fullscreen(None);
    }

    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    layout_all(
        chrome,
        panel,
        rail,
        setup,
        devtools_view,
        tabs,
        size,
        devtools_open,
        panel_mode,
        setup_visible,
    );
    for tab in tabs {
        let active = tab.id == active_tab;
        let _ = tab.view.set_visible(active);
        if active && !devtools_open {
            let _ = tab.view.focus();
        }
    }
    if devtools_open {
        let _ = devtools_view.focus();
    }
}

/// Recompute bounds (and chrome/rail/panel/setup/devtools visibility) for the
/// current window size, DevTools open/closed state, and open side panel.
fn layout_all(
    chrome: &WebView,
    panel: &WebView,
    rail: &WebView,
    setup: &WebView,
    devtools_view: &WebView,
    tabs: &[BrowserTab],
    size: LogicalSize<f64>,
    devtools_open: bool,
    panel_mode: Option<&str>,
    setup_visible: bool,
) {
    let panel_open = panel_mode.is_some();
    for tab in tabs {
        let _ = tab
            .view
            .set_bounds(tab_bounds(size, devtools_open, panel_open));
    }
    let _ = devtools_view.set_bounds(devtools_bounds(size));
    let _ = devtools_view.set_visible(devtools_open);
    let _ = chrome.set_visible(true);
    let _ = rail.set_visible(true);
    let _ = panel.set_visible(panel_open);
    let _ = setup.set_visible(setup_visible);
    let _ = setup.set_bounds(window_bounds(size));
    let _ = panel.set_bounds(panel_bounds(size, devtools_open));
    let _ = rail.set_bounds(rail_bounds(size));
    let _ = chrome.set_bounds(toolbar_bounds(size));
}

fn send_plugins_state(devtools_view: &WebView, loaded_plugins: &[plugins::LoadedPlugin]) {
    let state = plugins::plugins_state_json(loaded_plugins);
    let _ = devtools_view.evaluate_script(&format!("window.updatePlugins({state});"));
}

/// Ask the active tab for its HTML source, console entries, and resources.
/// The reply arrives as [`UserEvent::DevToolsPageData`].
fn refresh_devtools(tabs: &[BrowserTab], active_tab: u32, proxy: &EventLoopProxy<UserEvent>) {
    if let Some(tab) = tabs.iter().find(|tab| tab.id == active_tab) {
        let data_proxy = proxy.clone();
        let tab_id = tab.id;
        let _ = tab
            .view
            .evaluate_script_with_callback(devtools::INSPECT_PAGE_JS, move |result| {
                if let Some(value) = parse_callback_json(&result) {
                    let _ = data_proxy.send_event(UserEvent::DevToolsPageData {
                        tab_id,
                        payload: value.to_string(),
                    });
                }
            });
    }
}

/// Parse the string handed to an `evaluate_script_with_callback` callback:
/// either a JSON value, or a JSON string containing JSON.
fn parse_callback_json(result: &str) -> Option<serde_json::Value> {
    let value = serde_json::from_str::<serde_json::Value>(result).ok()?;
    match value {
        serde_json::Value::String(serialized) => serde_json::from_str(&serialized)
            .ok()
            .or(Some(serde_json::Value::String(serialized))),
        other => Some(other),
    }
}

fn suggested_html_filename(url: &str, title: &str) -> String {
    let base = if !title.trim().is_empty() {
        title.trim().to_string()
    } else {
        page_title_from_url(url)
    };
    let cleaned = base
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | ' ' | '.') {
                character
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim()
        .trim_matches('-')
        .to_string();
    let base = if cleaned.is_empty() {
        "acidify-page".to_string()
    } else {
        cleaned
    };
    if base.to_ascii_lowercase().ends_with(".html") || base.to_ascii_lowercase().ends_with(".htm") {
        base
    } else {
        format!("{base}.html")
    }
}

fn leave_tab(tab: &BrowserTab, sleep: bool) {
    if sleep {
        let _ = tab.view.evaluate_script(
            "document.querySelectorAll('audio,video').forEach(media => media.pause());",
        );
    }
    let _ = tab.view.set_visible(false);
}

fn apply_tab_sleep(tabs: &[BrowserTab], active_tab: u32, sleep: bool) {
    for tab in tabs.iter().filter(|tab| tab.id != active_tab) {
        leave_tab(tab, sleep);
    }
}

fn ipc_handler(proxy: EventLoopProxy<UserEvent>) -> impl Fn(http::Request<String>) + 'static {
    move |request| {
        if let Ok(message) = serde_json::from_str::<UiMessage>(request.body()) {
            let _ = proxy.send_event(UserEvent::Ui(message));
        }
    }
}

fn browser_ipc_handler(
    proxy: EventLoopProxy<UserEvent>,
) -> impl Fn(http::Request<String>) + 'static {
    move |request| {
        let Ok(message) = serde_json::from_str::<UiMessage>(request.body()) else {
            return;
        };
        let allowed = message.action == "toggle-fullscreen"
            || message.action == "toggle-devtools"
            || message.action == "focus-address"
            || (message.action == "shortcut"
                && matches!(
                    message.value.as_str(),
                    "refresh"
                        | "go-back"
                        | "go-forward"
                        | "new-tab"
                        | "close-tab"
                        | "toggle-devtools"
                ));
        if allowed {
            let _ = proxy.send_event(UserEvent::Ui(message));
        }
    }
}

fn toolbar_height(size: LogicalSize<f64>) -> f64 {
    (TOOLBAR_HEIGHT as f64).min((size.height - 120.0).max(0.0))
}

fn viewport_bounds(size: LogicalSize<f64>) -> Rect {
    let toolbar_height = toolbar_height(size);
    Rect {
        position: LogicalPosition::new(VERTICAL_BAR_WIDTH as f64, toolbar_height).into(),
        size: LogicalSize::new(
            (size.width - VERTICAL_BAR_WIDTH as f64).max(0.0),
            (size.height - toolbar_height).max(0.0),
        )
        .into(),
    }
}

/// Width taken by the side panel, clamped to the window.
fn panel_width(size: LogicalSize<f64>) -> f64 {
    (SIDEBAR_WIDTH as f64).min((size.width - VERTICAL_BAR_WIDTH as f64).max(0.0))
}

/// Height of the DevTools dock: never taller than the space below the toolbar.
fn dock_height(size: LogicalSize<f64>) -> f64 {
    DEVTOOLS_HEIGHT.min((size.height - toolbar_height(size)).max(0.0))
}

/// Tab viewport: right of the rail (and of the open side panel), below the
/// toolbar, and shrunk from below when the DevTools dock is open.
fn tab_bounds(size: LogicalSize<f64>, devtools_open: bool, panel_open: bool) -> Rect {
    let dock = if devtools_open { dock_height(size) } else { 0.0 };
    let top = toolbar_height(size);
    let left = VERTICAL_BAR_WIDTH as f64 + if panel_open { panel_width(size) } else { 0.0 };
    Rect {
        position: LogicalPosition::new(left, top).into(),
        size: LogicalSize::new(
            (size.width - left).max(0.0),
            (size.height - top - dock).max(0.0),
        )
        .into(),
    }
}

fn devtools_bounds(size: LogicalSize<f64>) -> Rect {
    let x = VERTICAL_BAR_WIDTH as f64;
    let height = dock_height(size);
    Rect {
        position: LogicalPosition::new(x, (size.height - height).max(0.0)).into(),
        size: LogicalSize::new((size.width - x).max(0.0), height.max(0.0)).into(),
    }
}

fn toolbar_bounds(size: LogicalSize<f64>) -> Rect {
    Rect {
        position: LogicalPosition::new(VERTICAL_BAR_WIDTH as f64, 0.0).into(),
        size: LogicalSize::new(
            (size.width - VERTICAL_BAR_WIDTH as f64).max(0.0),
            toolbar_height(size),
        )
        .into(),
    }
}

fn panel_bounds(size: LogicalSize<f64>, devtools_open: bool) -> Rect {
    let top = toolbar_height(size);
    let dock = if devtools_open { dock_height(size) } else { 0.0 };
    Rect {
        position: LogicalPosition::new(VERTICAL_BAR_WIDTH as f64, top).into(),
        size: LogicalSize::new(panel_width(size), (size.height - top - dock).max(0.0)).into(),
    }
}

fn rail_bounds(size: LogicalSize<f64>) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new((VERTICAL_BAR_WIDTH as f64).min(size.width), size.height).into(),
    }
}

fn window_bounds(size: LogicalSize<f64>) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: size.into(),
    }
}

fn update_views(
    chrome: &WebView,
    panel: &WebView,
    rail: &WebView,
    tabs: &[BrowserTab],
    active_tab: u32,
    data: &BrowserData,
    settings: &BrowserSettings,
    current_url: &str,
    panel_mode: Option<&str>,
    devtools_view: &WebView,
    devtools_open: bool,
) {
    let active_view = tabs.iter().find(|tab| tab.id == active_tab);
    let chrome_state = ChromeState {
        url: current_url,
        is_bookmarked: data.bookmarks.iter().any(|item| item.url == current_url),
        can_go_back: active_view
            .and_then(|tab| tab.view.can_go_back().ok())
            .unwrap_or(false),
        can_go_forward: active_view
            .and_then(|tab| tab.view.can_go_forward().ok())
            .unwrap_or(false),
        bookmarks: &data.bookmarks,
        tabs: tabs
            .iter()
            .map(|tab| TabButtonState {
                id: tab.id,
                title: tab.title.clone(),
                active: tab.id == active_tab,
            })
            .collect(),
        active_tab,
        theme: &settings.theme,
        search_provider: &settings.search_provider,
        devtools_open,
    };
    if let Ok(state) = serde_json::to_string(&chrome_state) {
        let _ = chrome.evaluate_script(&format!("window.updateBrowser({state});"));
    }
    if let Ok(state) = serde_json::to_string(&settings.theme) {
        let _ = rail.evaluate_script(&format!("window.updateRail({state});"));
        let _ = devtools_view.evaluate_script(&format!("window.setDevtoolsTheme({state});"));
    }

    if let Some(mode) = panel_mode {
        let panel_state = PanelState {
            mode,
            bookmarks: &data.bookmarks,
            history: &data.history,
            theme: &settings.theme,
            sleep_inactive_tabs: settings.sleep_inactive_tabs,
            search_provider: &settings.search_provider,
            proxy_enabled: settings.proxy_enabled,
            proxy_type: &settings.proxy_type,
            proxy_host: &settings.proxy_host,
            proxy_port: &settings.proxy_port,
        };
        if let Ok(state) = serde_json::to_string(&panel_state) {
            let _ = panel.evaluate_script(&format!("window.updatePanel({state});"));
        }
    }
}

/// Send a download notice to the toolbar toast. `status` is one of
/// `"started"`, `"done"`, or `"failed"`.
fn show_download_notice(chrome: &WebView, message: &str, status: &str) {
    if let (Ok(message), Ok(status)) = (
        serde_json::to_string(message),
        serde_json::to_string(status),
    ) {
        let _ = chrome.evaluate_script(&format!(
            "window.showDownloadNotice({message}, {status});"
        ));
    }
}

fn load_data() -> BrowserData {
    let path = data_file();
    fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str(&contents).ok())
        .unwrap_or_default()
}

fn load_settings() -> Option<BrowserSettings> {
    fs::read_to_string(settings_file())
        .ok()
        .and_then(|contents| serde_json::from_str(&contents).ok())
}

fn save_settings(settings: &BrowserSettings) {
    if let Ok(contents) = serde_json::to_string_pretty(settings) {
        let _ = fs::create_dir_all(app_data_dir());
        let _ = fs::write(settings_file(), contents);
    }
}

fn normalize_theme(theme: &str) -> &str {
    match theme {
        "black" => "black",
        "white" => "white",
        "acid-green" => "acid-green",
        "fire" => "fire",
        "rainbow" => "rainbow",
        "ocean" => "ocean",
        "violet" => "violet",
        "sunset" => "sunset",
        "rose" => "rose",
        _ => "light-green",
    }
}

fn normalize_search_provider(provider: &str) -> &str {
    match provider {
        "startpage" => "startpage",
        "brave" => "brave",
        "yahoo" => "yahoo",
        _ => DEFAULT_SEARCH_PROVIDER,
    }
}

fn normalize_proxy_type(proxy_type: &str) -> &str {
    match proxy_type {
        "socks5" => "socks5",
        _ => "http",
    }
}

fn proxy_configuration(settings: &BrowserSettings) -> Option<ProxyConfig> {
    if !settings.proxy_enabled {
        return None;
    }
    let host = settings.proxy_host.trim();
    let port = settings.proxy_port.trim().parse::<u16>().ok()?;
    if host.is_empty()
        || port == 0
        || !host.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(character, '.' | '-' | '_' | ':' | '%' | '[' | ']')
        })
    {
        return None;
    }
    let endpoint = ProxyEndpoint {
        host: host.to_string(),
        port: port.to_string(),
    };
    Some(match normalize_proxy_type(&settings.proxy_type) {
        "socks5" => ProxyConfig::Socks5(endpoint),
        _ => ProxyConfig::Http(endpoint),
    })
}

fn proxy_settings_changed(before: &BrowserSettings, after: &BrowserSettings) -> bool {
    if before.proxy_enabled != after.proxy_enabled {
        return true;
    }
    before.proxy_enabled
        && (before.proxy_type != after.proxy_type
            || before.proxy_host.trim() != after.proxy_host.trim()
            || before.proxy_port.trim() != after.proxy_port.trim())
}

fn save_data(data: &BrowserData) {
    let path = data_file();
    if let Some(directory) = path.parent() {
        let _ = fs::create_dir_all(directory);
    }
    if let Ok(contents) = serde_json::to_string_pretty(data) {
        let _ = fs::write(path, contents);
    }
}

fn data_file() -> PathBuf {
    app_data_dir().join("browser-data.json")
}

fn settings_file() -> PathBuf {
    app_data_dir().join("browser-settings.json")
}

fn app_data_dir() -> PathBuf {
    let app_data = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    app_data.join("AcidifyBrowser")
}

fn resolve_address(input: &str, provider: &str) -> String {
    let input = input.trim();
    if input.is_empty() {
        return String::new();
    }

    if is_help_address(input) {
        return "acidify.help".into();
    }

    if let Ok(url) = Url::parse(input) {
        if matches!(url.scheme(), "http" | "https") {
            return url.into();
        }
        if url.scheme() == "file"
            && url
                .to_file_path()
                .ok()
                .is_some_and(|path| is_html_file(&path))
        {
            return url.into();
        }
    }

    let local_path = Path::new(input);
    if local_path.is_file() && is_html_file(local_path) {
        if let Ok(url) = Url::from_file_path(local_path) {
            return url.into();
        }
    }

    if input.starts_with("localhost") || input.starts_with('[') || is_ip_address(input) {
        let address = format!("http://{input}");
        if Url::parse(&address).is_ok() {
            return address;
        }
    }

    if input.contains('.') {
        let address = format!("https://{input}");
        if Url::parse(&address).is_ok() {
            return address;
        }
    }

    let encoded = input
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                (byte as char).to_string()
            } else if byte == b' ' {
                "+".to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect::<String>();
    let search_url = match normalize_search_provider(provider) {
        "startpage" => "https://www.startpage.com/sp/search?query=",
        "brave" => "https://search.brave.com/search?q=",
        "yahoo" => "https://search.yahoo.com/search?p=",
        _ => "https://duckduckgo.com/?q=",
    };
    format!("{search_url}{encoded}")
}

fn is_ip_address(input: &str) -> bool {
    let host = input.split('/').next().unwrap_or(input);
    let host = host.split(':').next().unwrap_or(host);
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

fn home_page_html(provider: &str, theme: &str) -> String {
    HOME_HTML
        .replace("__LOGO_DATA_URI__", logo_data_uri())
        .replace("__SEARCH_PROVIDER__", normalize_search_provider(provider))
        .replace("__THEME__", normalize_theme(theme))
}

fn is_web_url(value: &str) -> bool {
    Url::parse(value)
        .map(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or(false)
}

fn is_help_address(value: &str) -> bool {
    value
        .trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case("acidify.help")
}

fn is_html_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "html" | "htm"))
}

fn is_html_file_url(value: &str) -> bool {
    Url::parse(value)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .is_some_and(|path| is_html_file(&path))
}

fn is_browsable_url(value: &str) -> bool {
    is_web_url(value) || is_html_file_url(value) || is_help_address(value)
}

fn load_destination(view: &WebView, destination: &str, settings: &BrowserSettings) {
    if is_help_address(destination) {
        let _ = view.load_html(&help_page_html(&settings.theme, &settings.search_provider));
    } else if !destination.is_empty() {
        let _ = view.load_url(destination);
    }
}

fn help_page_html(theme: &str, provider: &str) -> String {
    HELP_HTML
        .replace("__THEME__", normalize_theme(theme))
        .replace("__SEARCH_PROVIDER__", normalize_search_provider(provider))
}

fn connection_error_page_html(requested: &str, suggestion: Option<&str>, theme: &str) -> String {
    let requested = escape_html(requested);
    let (message, actions) = if let Some(suggestion) = suggestion {
        let suggestion = escape_html(suggestion);
        (
            format!("We couldn't reach <code>{requested}</code>. Did you mean:"),
            format!(
                "<a class=\"primary\" href=\"{suggestion}\">Open {suggestion}</a><a class=\"secondary\" href=\"{requested}\">Try the address I entered</a>"
            ),
        )
    } else {
        (
            format!(
                "We couldn't connect to <code>{requested}</code>. Check the address or your internet connection and try again."
            ),
            format!("<a class=\"primary\" href=\"{requested}\">Try again</a>"),
        )
    };
    ERROR_PAGE_HTML
        .replace("__THEME__", normalize_theme(theme))
        .replace("__WARNING_IMAGE__", warning_data_uri())
        .replace("__ERROR_MESSAGE__", &message)
        .replace("__ERROR_ACTIONS__", &actions)
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn warning_data_uri() -> &'static str {
    static WARNING: OnceLock<String> = OnceLock::new();
    WARNING.get_or_init(|| {
        format!(
            "data:image/png;base64,{}",
            STANDARD.encode(include_bytes!("../warning.png"))
        )
    })
}

fn parse_page_inspection(result: &str) -> Option<PageInspection> {
    serde_json::from_str::<PageInspection>(result)
        .ok()
        .or_else(|| {
            serde_json::from_str::<String>(result)
                .ok()
                .and_then(|serialized| serde_json::from_str(&serialized).ok())
        })
}

fn same_page_url(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    matches!((Url::parse(left), Url::parse(right)), (Ok(left), Ok(right)) if left == right)
}

fn page_has_connection_error(text: &str) -> bool {
    let text = text.to_lowercase().replace('’', "'");
    [
        "err_name_not_resolved",
        "err_internet_disconnected",
        "err_connection_refused",
        "err_connection_timed_out",
        "err_address_unreachable",
        "err_proxy_connection_failed",
        "err_tunnel_connection_failed",
        "err_ssl_protocol_error",
        "dns_probe_finished",
        "this site can't be reached",
        "the site can't be reached",
        "can't reach this page",
        "this webpage is not available",
        "there is no internet connection",
        "we can't connect to the server",
        "server not found",
        "unable to connect",
    ]
    .iter()
    .any(|message| text.contains(message))
}

fn suggested_url(requested: &str) -> Option<String> {
    const KNOWN_SITES: &[&str] = &[
        "google.com",
        "youtube.com",
        "yahoo.com",
        "duckduckgo.com",
        "startpage.com",
        "search.brave.com",
        "wikipedia.org",
        "github.com",
        "microsoft.com",
        "apple.com",
        "amazon.com",
        "reddit.com",
        "discord.com",
        "roblox.com",
        "instagram.com",
        "tiktok.com",
        "facebook.com",
        "bing.com",
        "netflix.com",
        "kahoot.com",
        "scratch.mit.edu",
        "canva.com",
    ];

    let mut address = Url::parse(requested).ok()?;
    if !matches!(address.scheme(), "http" | "https")
        || address.port().is_some()
        || !address.username().is_empty()
        || address.password().is_some()
    {
        return None;
    }
    let host = address
        .host_str()?
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    let threshold = if host.len() <= 7 { 1 } else { 2 };
    let candidate = KNOWN_SITES
        .iter()
        .map(|site| (*site, edit_distance(&host, site)))
        .filter(|(site, distance)| *site != host && *distance > 0 && *distance <= threshold)
        .min_by_key(|(_, distance)| *distance)?
        .0;
    address.set_host(Some(candidate)).ok()?;
    Some(address.into())
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right = right.as_bytes();
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    for (row, left_byte) in left.bytes().enumerate() {
        let mut current = vec![row + 1; right.len() + 1];
        for (column, right_byte) in right.iter().enumerate() {
            current[column + 1] = (current[column] + 1)
                .min(previous[column + 1] + 1)
                .min(previous[column] + usize::from(left_byte != *right_byte));
        }
        previous = current;
    }
    previous[right.len()]
}

fn page_display_title(title: &str, url: &str) -> String {
    if title.trim().is_empty() {
        page_title_from_url(url)
    } else {
        title.trim().to_string()
    }
}

fn page_title_from_url(value: &str) -> String {
    if is_help_address(value) {
        return "Acidify Help".into();
    }
    Url::parse(value)
        .ok()
        .and_then(|url| {
            if url.scheme() == "file" {
                url.to_file_path().ok().and_then(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_string)
                })
            } else {
                url.host_str().map(str::to_string)
            }
        })
        .unwrap_or_else(|| value.to_string())
}

#[cfg(windows)]
fn open_html_file_dialog() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct OpenFileNameW {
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
        fn GetOpenFileNameW(dialog: *mut OpenFileNameW) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetActiveWindow() -> *mut c_void;
    }

    let filter = "HTML files\0*.html;*.htm\0All files\0*.*\0\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let title = "Open an HTML file\0".encode_utf16().collect::<Vec<_>>();
    let extension = "html\0".encode_utf16().collect::<Vec<_>>();
    let mut file = vec![0u16; 32_768];
    let mut dialog = OpenFileNameW {
        struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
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
        flags: 0x0000_0008 | 0x0000_0800 | 0x0000_1000 | 0x0008_0000,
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
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    let end = file.iter().position(|unit| *unit == 0)?;
    let path = PathBuf::from(std::ffi::OsString::from_wide(&file[..end]));
    is_html_file(&path).then_some(path)
}

#[cfg(not(windows))]
fn open_html_file_dialog() -> Option<PathBuf> {
    None
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn record_visit(data: &mut BrowserData, url: &str, title: &str) {
    let visited_at = unix_seconds();
    if let Some(latest) = data.history.first_mut() {
        if latest.url == url {
            latest.title = title.to_string();
            latest.visited_at = visited_at;
            save_data(data);
            return;
        }
    }
    data.history.insert(
        0,
        Visit {
            title: title.to_string(),
            url: url.to_string(),
            visited_at,
        },
    );
    data.history.truncate(300);
    save_data(data);
}

fn logo_data_uri() -> &'static str {
    static LOGO: OnceLock<String> = OnceLock::new();
    LOGO.get_or_init(|| {
        format!(
            "data:image/jpeg;base64,{}",
            STANDARD.encode(include_bytes!("../acidify-logo.jpg"))
        )
    })
}

const PAGE_SHORTCUTS: &str = r#"
window.addEventListener('keydown', event => {
  if (event.key === 'F11' && !event.repeat) {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'toggle-fullscreen' }));
  } else if (event.key === 'F12' || (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'i')) {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'toggle-devtools' }));
  } else if (event.ctrlKey && event.key.toLowerCase() === 'l') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'focus-address' }));
  } else if (event.ctrlKey && event.key.toLowerCase() === 'r') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'shortcut', value: 'refresh' }));
  } else if (event.ctrlKey && event.key.toLowerCase() === 't') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'shortcut', value: 'new-tab' }));
  } else if (event.ctrlKey && event.key.toLowerCase() === 'w') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'shortcut', value: 'close-tab' }));
  } else if (event.altKey && event.key === 'ArrowLeft') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'shortcut', value: 'go-back' }));
  } else if (event.altKey && event.key === 'ArrowRight') {
    event.preventDefault();
    window.ipc.postMessage(JSON.stringify({ action: 'shortcut', value: 'go-forward' }));
  }
}, true);
"#;

const CHROME_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    :root { color-scheme: dark; font-family: "Segoe UI", Inter, system-ui, sans-serif; background: var(--page); color: var(--fg); --page:#111318; --surface:#1a1c22; --raised:#202229; --hover:#252830; --border:#30333a; --line:#1f2228; --fg:#f3f1ed; --muted:#969aa2; --faint:#777c86; --accent:#c9ef77; --tool-fg:#b3b5bb; --chip-fg:#aeb1b8; --tab-bg:#1b1d23; --tab-active:#262a31; --tab-active-line:#aaca5d; }
    :root[data-theme="light-green"] { color-scheme: light; --page:#dfedcc; --surface:#f1f7e8; --raised:#eaf2dd; --hover:#d6e6c3; --border:#c5d7b2; --line:#d0dfc2; --fg:#283321; --muted:#536248; --faint:#65745a; --accent:#557d2e; --tool-fg:#42533a; --chip-fg:#405238; --tab-bg:#d7e6c7; --tab-active:#cfe2b9; --tab-active-line:#789c4e; }
    :root[data-theme="acid-green"] { color-scheme:light; --page:#dff7b5; --surface:#f1ffdb; --raised:#e7f9c8; --hover:#c9ed91; --border:#a6d16e; --line:#c4e79a; --fg:#24351a; --muted:#4b6335; --faint:#607a47; --accent:#4d9b16; --tool-fg:#355324; --chip-fg:#355324; --tab-bg:#cfeaa5; --tab-active:#c2e58e; --tab-active-line:#4d9b16; }
    :root[data-theme="fire"] { color-scheme:light; --page:#ffe1c4; --surface:#fff1e2; --raised:#ffe8d3; --hover:#ffd1a8; --border:#efb48c; --line:#f4c5a4; --fg:#422118; --muted:#80503c; --faint:#916450; --accent:#e64b2e; --tool-fg:#703023; --chip-fg:#703023; --tab-bg:#f8d2b4; --tab-active:#ffc79e; --tab-active-line:#c83127; }
    :root[data-theme="white"] { color-scheme: light; --page:#ffffff; --surface:#f7f7f7; --raised:#eeeeee; --hover:#e8e8e8; --border:#dddddd; --line:#e9e9e9; --fg:#282828; --muted:#686868; --faint:#777777; --accent:#557d35; --tool-fg:#444444; --chip-fg:#4d4d4d; --tab-bg:#f0f0f0; --tab-active:#e3e3e3; --tab-active-line:#84a95a; }
    :root[data-theme="black"] { --page:#08090a; --surface:#141517; --raised:#1c1d20; --hover:#252629; --border:#34363a; --line:#222427; --fg:#f3f3f3; --muted:#a0a3a9; --faint:#858991; --accent:#b7e359; --tool-fg:#c0c2c6; --chip-fg:#c0c2c6; --tab-bg:#151619; --tab-active:#232529; --tab-active-line:#b7e359; }
    :root[data-theme="rainbow"] { color-scheme:light; --page:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --surface:#ffffffb8; --raised:#ffffffcc; --hover:#ffffffd9; --border:#d8b4e2; --line:#e5cdea; --fg:#43224f; --muted:#7a557f; --faint:#96699e; --accent:#9333ea; --tool-fg:#6b3a7d; --chip-fg:#6b3a7d; --tab-bg:#ffffff99; --tab-active:#ffffffd9; --tab-active-line:#9333ea; }
    :root[data-theme="ocean"] { color-scheme:light; --page:#d7eafe; --surface:#eef6ff; --raised:#e3f0fd; --hover:#c8e2fa; --border:#a9cdec; --line:#bcd9f5; --fg:#0f2e4d; --muted:#4a6b8a; --faint:#5d7f9c; --accent:#0284c7; --tool-fg:#2b567a; --chip-fg:#2b567a; --tab-bg:#c9e2fb; --tab-active:#bcd9f9; --tab-active-line:#0284c7; }
    :root[data-theme="violet"] { color-scheme:dark; --page:#150e29; --surface:#211638; --raised:#2a1c47; --hover:#34235a; --border:#46326e; --line:#352453; --fg:#f1ebff; --muted:#b3a6d9; --faint:#9688bd; --accent:#c4b5fd; --tool-fg:#cfc3f2; --chip-fg:#cfc3f2; --tab-bg:#1b1233; --tab-active:#2c1d4e; --tab-active-line:#a78bfa; }
    :root[data-theme="sunset"] { color-scheme:light; --page:#ffe7c2; --surface:#fff3df; --raised:#ffe9cd; --hover:#ffd9a8; --border:#f2b879; --line:#f7c795; --fg:#4a2410; --muted:#8a5530; --faint:#9c6a44; --accent:#ea580c; --tool-fg:#7c3f16; --chip-fg:#7c3f16; --tab-bg:#ffdcb3; --tab-active:#ffcf99; --tab-active-line:#ea580c; }
    :root[data-theme="rose"] { color-scheme:light; --page:#ffe3ef; --surface:#fff0f6; --raised:#ffe0ee; --hover:#ffc7dd; --border:#f5a8c5; --line:#f9c2d8; --fg:#4f1029; --muted:#8f4665; --faint:#a15d78; --accent:#db2777; --tool-fg:#7c2949; --chip-fg:#7c2949; --tab-bg:#ffd3e4; --tab-active:#ffbcd6; --tab-active-line:#db2777; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    * { box-sizing: border-box; }
    body { margin: 0; height: 184px; overflow: hidden; border-bottom: 1px solid var(--border); background: var(--page); }
    .top { height: 43px; display: flex; align-items: center; padding: 0 24px; gap: 10px; }
    .mark { width: 36px; height: 36px; flex: none; display: block; object-fit: cover; border: 1px solid #292b31; border-radius: 10px; background: #111318; }
    .brand { font-size: 14px; font-weight: 750; letter-spacing: -.2px; }
    .caption { color: var(--faint); font-size: 10px; letter-spacing: 1.5px; font-weight: 700; margin-left: 2px; }
    .online { margin-left: auto; display: flex; align-items: center; gap: 7px; color: var(--muted); font-size: 11px; }
    .online i { width: 7px; height: 7px; display: block; border-radius: 50%; background: var(--accent); box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 40%, transparent); }
    .nav { height: 59px; display: flex; align-items: center; padding: 0 20px; gap: 9px; }
    .nav-buttons { display: flex; gap: 5px; flex: none; }
    button { color: inherit; font: inherit; cursor: pointer; border: 0; }
    .icon-btn { width: 34px; height: 34px; border-radius: 11px; display: grid; place-items: center; background: transparent; color: var(--muted); transition: background .14s, color .14s, transform .14s; }
    .icon-btn:hover { background: var(--hover); color: var(--fg); }
    .icon-btn:active { transform: scale(.95); }
    .icon-btn:disabled { opacity: .32; cursor: default; }
    .icon-btn svg { width: 17px; height: 17px; stroke: currentColor; stroke-width: 1.7; fill: none; stroke-linecap: round; stroke-linejoin: round; }
    .address-wrap { height: 40px; min-width: 150px; flex: 1; display: flex; align-items: center; gap: 9px; border: 1px solid var(--border); border-radius: 13px; background: var(--surface); padding: 0 13px; transition: border-color .15s, background .15s; }
    .address-wrap:focus-within { border-color: var(--accent); background: var(--surface); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 12%, transparent); }
    .engine { width: 116px; height: 29px; flex: none; padding: 0 7px 0 1px; border: 0; border-right: 1px solid var(--border); outline: 0; background: transparent; color: var(--tool-fg); font: 11px "Segoe UI", system-ui, sans-serif; cursor: pointer; }
    .engine option { background: var(--surface); color: var(--fg); }
    .lock { width: 15px; height: 15px; flex: none; color: var(--accent); }
    .lock svg { display: block; width: 15px; height: 15px; stroke: currentColor; stroke-width: 1.6; fill: none; stroke-linecap: round; stroke-linejoin: round; }
    input { width: 100%; min-width: 0; outline: 0; border: 0; background: transparent; color: var(--fg); font: 12px "Segoe UI", system-ui, sans-serif; }
    input::placeholder { color: var(--faint); }
    .inside { flex: none; color: var(--muted); }
    .inside:hover { color: var(--accent); }
    .tools { display: flex; gap: 5px; flex: none; }
    .tool { height: 35px; padding: 0 11px; border: 1px solid transparent; border-radius: 11px; display: flex; align-items: center; gap: 7px; background: transparent; color: var(--tool-fg); font-size: 11px; font-weight: 600; transition: .15s; }
    .tool:hover { border-color: var(--border); background: var(--raised); color: var(--fg); }
    .tool svg { width: 15px; height: 15px; stroke: currentColor; stroke-width: 1.7; fill: none; stroke-linecap: round; stroke-linejoin: round; }
    .tool.active { color: var(--accent); }
    .bookmark-row { height: 42px; display: flex; align-items: center; padding: 0 24px; gap: 8px; border-top: 1px solid var(--line); }
    .bookmarks-label { color: var(--faint); font-size: 10px; text-transform: uppercase; letter-spacing: 1.1px; font-weight: 700; margin-right: 3px; }
    .bookmark-chip { min-width: 0; max-width: 180px; height: 27px; padding: 0 10px; display: inline-flex; align-items: center; gap: 7px; border: 1px solid transparent; border-radius: 8px; background: transparent; color: var(--chip-fg); font-size: 11px; }
    .bookmark-chip:hover { border-color: var(--border); background: var(--tab-bg); color: var(--fg); }
    .bookmark-chip span { width: 6px; height: 6px; flex: none; border-radius: 2px; background: var(--accent); }
    .bookmark-chip b { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-weight: 550; }
    .empty { color: var(--faint); font-size: 11px; }
    .tab-row { height: 40px; display: flex; align-items: center; padding: 0 19px; gap: 7px; border-top: 1px solid var(--line); }
    .tab-list { min-width: 0; flex: 1; height: 100%; display: flex; align-items: center; gap: 5px; overflow: hidden; }
    .tab-chip { min-width: 105px; max-width: 210px; height: 30px; display: flex; align-items: center; gap: 5px; padding: 0 6px 0 11px; border: 1px solid transparent; border-radius: 9px 9px 0 0; background: var(--tab-bg); color: var(--tool-fg); font-size: 11px; }
    .tab-chip.active { border-color: var(--border); border-bottom-color: var(--page); background: var(--page); color: var(--fg); }
    .tab-title { min-width: 0; flex: 1; overflow: hidden; text-align: left; text-overflow: ellipsis; white-space: nowrap; }
    .tab-close { width: 19px; height: 19px; flex: none; border-radius: 6px; background: transparent; color: var(--muted); font-size: 14px; line-height: 1; }
    .tab-close:hover { background: var(--hover); color: var(--fg); }
    .tab-action { height: 28px; display: flex; align-items: center; gap: 5px; padding: 0 9px; border-radius: 8px; background: transparent; color: var(--tool-fg); font-size: 10px; }
    .tab-action:hover { background: var(--hover); color: var(--fg); }
    .tab-action svg { width: 14px; height: 14px; stroke: currentColor; stroke-width: 1.8; fill: none; stroke-linecap: round; }
    #download-notice { position:fixed; z-index:10; top:10px; right:18px; max-width:min(420px,calc(100vw - 36px)); display:flex; align-items:center; gap:9px; padding:10px 15px 11px; border:1px solid var(--border); border-radius:12px; background:var(--raised); color:var(--fg); box-shadow:0 10px 28px #0003; font:12px "Segoe UI",system-ui,sans-serif; opacity:0; transform:translateY(-10px) scale(.97); transition:opacity .2s ease, transform .2s ease; pointer-events:none; overflow:hidden; }
    #download-notice.visible { opacity:1; transform:none; }
    #download-notice .notice-icon { width:20px; height:20px; flex:none; display:grid; place-items:center; border-radius:7px; background:color-mix(in srgb, var(--accent) 16%, transparent); color:var(--accent); font-size:11px; font-weight:800; }
    #download-notice.failed .notice-icon { background:#b34d4526; color:#c0564d; }
    #download-notice::after { content:""; position:absolute; left:0; right:0; bottom:0; height:2px; background:var(--accent); transform:scaleX(0); transform-origin:left; opacity:.7; }
    #download-notice.visible::after { animation:notice-progress 4.5s linear forwards; }
    @keyframes notice-progress { from { transform:scaleX(1); } to { transform:scaleX(0); } }
    @keyframes chip-in { from { opacity:0; transform:translateY(4px) scale(.96); } }
    @keyframes dot-pulse { 50% { opacity:.35; } }
    .online i { animation:dot-pulse 2.6s ease-in-out infinite; }
    .tab-chip.enter, .bookmark-chip.enter { animation:chip-in .18s ease both; }
    .tab-chip, .bookmark-chip, .tab-action { transition:background .15s, color .15s, border-color .15s, transform .1s; }
    .tool:active, .bookmark-chip:active, .tab-action:active, .tab-close:active { transform:scale(.94); }
    body { transition:background-color .25s ease, color .25s ease; }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
    @media (max-width: 820px) { .tool span, .caption, .online, .tab-action span { display: none; } .top { padding-left: 15px; } .nav { padding: 0 11px; gap: 4px; } .bookmark-row { padding: 0 14px; } .tab-row { padding: 0 10px; } }
  </style>
</head>
<body>
  <div id="download-notice" role="status" aria-live="polite"><span id="download-icon" class="notice-icon" aria-hidden="true">↓</span><span id="download-message"></span></div>
  <header class="top">
    <img class="mark" src="__LOGO_DATA_URI__" alt="Acidify Browser logo">
    <div class="brand">acidify</div><div class="caption">BROWSER</div>
    <div class="online"><i></i><span>Ready to explore</span></div>
  </header>
  <main class="nav">
    <div class="nav-buttons">
      <button id="back" class="icon-btn" title="Go back" aria-label="Go back" onclick="send('go-back')"><svg viewBox="0 0 24 24"><path d="m14.5 5-7 7 7 7M8 12h12"/></svg></button>
      <button id="forward" class="icon-btn" title="Go forward" aria-label="Go forward" onclick="send('go-forward')"><svg viewBox="0 0 24 24"><path d="m9.5 5 7 7-7 7M16 12H4"/></svg></button>
      <button class="icon-btn" title="Refresh page" aria-label="Refresh page" onclick="send('refresh')"><svg viewBox="0 0 24 24"><path d="M20 7v5h-5M4.6 9a7.5 7.5 0 0 1 12.6-2L20 12M4 17v-5h5m10.4 3a7.5 7.5 0 0 1-12.6 2L4 12"/></svg></button>
    </div>
    <form class="address-wrap" onsubmit="event.preventDefault(); send('navigate', document.getElementById('address').value)">
      <span class="lock" aria-hidden="true"><svg viewBox="0 0 20 20"><rect x="4" y="8" width="12" height="9" rx="2"/><path d="M6.5 8V5.5a3.5 3.5 0 0 1 7 0V8M10 11.5v2"/></svg></span>
      <select id="provider" class="engine" aria-label="Search engine" title="Choose search engine" onchange="send('change-search-provider', this.value)"><option value="duckduckgo">DuckDuckGo</option><option value="startpage">Startpage</option><option value="brave">Brave Search</option><option value="yahoo">Yahoo</option></select>
      <input id="address" type="text" spellcheck="false" autocomplete="off" autocapitalize="off" placeholder="Search or enter a web address" aria-label="Search or enter a web address">
      <button class="icon-btn inside" type="submit" title="Go" aria-label="Go"><svg viewBox="0 0 24 24"><path d="M5 12h14m-6-6 6 6-6 6"/></svg></button>
    </form>
    <div class="tools">
      <button id="bookmark" class="tool" title="Save this page" onclick="send('bookmark')"><svg viewBox="0 0 24 24"><path d="M6 4.8A1.8 1.8 0 0 1 7.8 3h8.4A1.8 1.8 0 0 1 18 4.8V21l-6-4-6 4z"/></svg><span>Save</span></button>
      <button id="show-bookmarks" class="tool" title="Show bookmarks" onclick="send('toggle-panel','bookmarks')"><svg viewBox="0 0 24 24"><path d="M5 5.2A2.2 2.2 0 0 1 7.2 3h11v15h-11A2.2 2.2 0 0 0 5 20.2zM5 5.2v15M8.5 7H15m-6.5 3H15"/></svg><span>Bookmarks</span></button>
      <button id="show-history" class="tool" title="Show history" onclick="send('toggle-panel','history')"><svg viewBox="0 0 24 24"><path d="M4 11a8 8 0 1 1 2.3 5.7M4 5v6h6m2-2v4l2.5 1.5"/></svg><span>History</span></button>
      <button id="show-settings" class="tool" title="Settings" onclick="send('toggle-panel','settings')"><svg viewBox="0 0 24 24"><path d="M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7Z"/><path d="m19.4 15 .1.1 1 1.7-1.8 3-2-.5-.3.1-1 .6-.6 2h-3.6l-.6-2-1-.6-.3-.1-2 .5-1.8-3 1-1.7-.1-.3v-1.2l.1-.3-1-1.7 1.8-3 2 .5.3-.1 1-.6.6-2h3.6l.6 2 1 .6.3.1 2-.5 1.8 3-1 1.7.1.3v1.2Z" transform="translate(0 -1) scale(.94) translate(.75 .4)"/></svg><span>Settings</span></button>
      <button id="devtools-btn" class="tool" title="DevTools — view page source, console and DLL plugins (F12)" onclick="send('toggle-devtools')"><svg viewBox="0 0 24 24"><path d="m8.5 8-4.5 4 4.5 4m7-8 4.5 4-4.5 4M13.5 4l-3 16"/></svg><span>DevTools</span></button>
    </div>
  </main>
  <nav id="bookmark-row" class="bookmark-row" aria-label="Saved bookmarks"><span class="bookmarks-label">Favorites</span><span class="empty">Save a page to keep it close.</span></nav>
  <nav class="tab-row" aria-label="Browser tabs">
    <div id="tab-list" class="tab-list"></div>
    <button class="tab-action" title="Open a new tab" onclick="send('new-tab')"><svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg><span>New tab</span></button>
  </nav>
  <script>
    function send(action, value = '') { window.ipc.postMessage(JSON.stringify({ action, value })); }
    let downloadNoticeTimer;
    window.showDownloadNotice = (message, status = 'done') => {
      const notice = document.getElementById('download-notice');
      document.getElementById('download-message').textContent = message;
      document.getElementById('download-icon').textContent = status === 'failed' ? '!' : status === 'started' ? '↓' : '✓';
      notice.classList.toggle('failed', status === 'failed');
      notice.classList.remove('visible');
      void notice.offsetWidth;
      notice.classList.add('visible');
      clearTimeout(downloadNoticeTimer);
      downloadNoticeTimer = setTimeout(() => notice.classList.remove('visible'), 4500);
    };
    window.addEventListener('keydown', event => {
      if (event.key === 'F11') {
        event.preventDefault(); send('toggle-fullscreen');
      } else if (event.key === 'F12' || (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'i')) {
        event.preventDefault(); send('toggle-devtools');
      } else if (event.ctrlKey && event.key.toLowerCase() === 'l') {
        event.preventDefault(); send('focus-address');
      } else if (event.ctrlKey && event.key.toLowerCase() === 'r') {
        event.preventDefault(); send('refresh');
      } else if (event.ctrlKey && event.key.toLowerCase() === 't') {
        event.preventDefault(); send('new-tab');
      } else if (event.ctrlKey && event.key.toLowerCase() === 'w') {
        event.preventDefault(); send('close-tab', String(window.activeTabId ?? ''));
      } else if (event.altKey && event.key === 'ArrowLeft') {
        event.preventDefault(); send('go-back');
      } else if (event.altKey && event.key === 'ArrowRight') {
        event.preventDefault(); send('go-forward');
      }
    }, true);
    window.updateBrowser = state => {
      document.documentElement.dataset.theme = state.theme;
      window.activeTabId = state.active_tab;
      const tabSignature = state.tabs.map(tab => tab.id).join(',');
      const tabsChanged = tabSignature !== window.__tabSignature;
      window.__tabSignature = tabSignature;
      const bookmarkSignature = state.bookmarks.map(item => item.url).join('\n');
      const bookmarksChanged = bookmarkSignature !== window.__bookmarkSignature;
      window.__bookmarkSignature = bookmarkSignature;
      const address = document.getElementById('address');
      if (document.activeElement !== address) address.value = state.url;
      document.getElementById('provider').value = state.search_provider;
      document.getElementById('back').disabled = !state.can_go_back;
      document.getElementById('forward').disabled = !state.can_go_forward;
      document.getElementById('devtools-btn').classList.toggle('active', !!state.devtools_open);
      const bookmark = document.getElementById('bookmark');
      bookmark.classList.toggle('active', state.is_bookmarked);
      bookmark.title = state.is_bookmarked ? 'Remove this bookmark' : 'Save this page';
      bookmark.querySelector('span').textContent = state.is_bookmarked ? 'Saved' : 'Save';
      const row = document.getElementById('bookmark-row');
      row.replaceChildren();
      const label = document.createElement('span'); label.className = 'bookmarks-label'; label.textContent = 'Favorites'; row.append(label);
      if (!state.bookmarks.length) { const empty = document.createElement('span'); empty.className = 'empty'; empty.textContent = 'Save a page to keep it close.'; row.append(empty); }
      state.bookmarks.slice(0, 7).forEach(item => {
        const chip = document.createElement('button'); chip.className = 'bookmark-chip' + (bookmarksChanged ? ' enter' : ''); chip.title = item.url;
        const dot = document.createElement('span'); dot.setAttribute('aria-hidden', 'true');
        const name = document.createElement('b'); name.textContent = item.title;
        chip.append(dot, name); chip.onclick = () => send('open-item', item.url); row.append(chip);
      });
      if (state.bookmarks.length > 7) { const more = document.createElement('button'); more.className = 'bookmark-chip'; more.textContent = 'More'; more.onclick = () => send('toggle-panel', 'bookmarks'); row.append(more); }
      const tabList = document.getElementById('tab-list'); tabList.replaceChildren();
      state.tabs.forEach(tab => {
        const chip = document.createElement('div'); chip.className = 'tab-chip' + (tab.active ? ' active' : '') + (tabsChanged ? ' enter' : '');
        const title = document.createElement('button'); title.className = 'tab-title'; title.textContent = tab.title || 'New tab'; title.title = tab.title || tab.url; title.onclick = () => send('switch-tab', String(tab.id));
        const close = document.createElement('button'); close.className = 'tab-close'; close.textContent = '×'; close.title = 'Close tab'; close.setAttribute('aria-label', 'Close tab'); close.onclick = event => { event.stopPropagation(); send('close-tab', String(tab.id)); };
        chip.append(title, close); tabList.append(chip);
      });
    };
  </script>
</body>
</html>"##;

const RAIL_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    :root { color-scheme: dark; font-family: "Segoe UI", system-ui, sans-serif; --bg:#111318; --border:#30333a; --fg:#f3f1ed; --muted:#969aa2; --hover:#252830; --accent:#c9ef77; background:var(--bg); color:var(--fg); }
    :root[data-theme="light-green"] { color-scheme:light; --bg:#dfedcc; --border:#c5d7b2; --fg:#283321; --muted:#536248; --hover:#d0e3bc; --accent:#557d2e; }
    :root[data-theme="acid-green"] { color-scheme:light; --bg:#dff7b5; --border:#a6d16e; --fg:#24351a; --muted:#4b6335; --hover:#c9ed91; --accent:#4d9b16; }
    :root[data-theme="fire"] { color-scheme:light; --bg:#ffe1c4; --border:#efb48c; --fg:#422118; --muted:#80503c; --hover:#ffd1a8; --accent:#e64b2e; }
    :root[data-theme="white"] { color-scheme:light; --bg:#fff; --border:#ddd; --fg:#282828; --muted:#686868; --hover:#eee; --accent:#557d35; }
    :root[data-theme="black"] { --bg:#08090a; --border:#292b2f; --fg:#f3f3f3; --muted:#a0a3a9; --hover:#252629; --accent:#b7e359; }
    :root[data-theme="rainbow"] { color-scheme:light; --bg:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --border:#d8b4e2; --fg:#43224f; --muted:#7a557f; --hover:#ffffffb3; --accent:#9333ea; }
    :root[data-theme="ocean"] { color-scheme:light; --bg:#d7eafe; --border:#a9cdec; --fg:#0f2e4d; --muted:#4a6b8a; --hover:#c8e2fa; --accent:#0284c7; }
    :root[data-theme="violet"] { color-scheme:dark; --bg:#150e29; --border:#46326e; --fg:#f1ebff; --muted:#b3a6d9; --hover:#34235a; --accent:#c4b5fd; }
    :root[data-theme="sunset"] { color-scheme:light; --bg:#ffe7c2; --border:#f2b879; --fg:#4a2410; --muted:#8a5530; --hover:#ffd9a8; --accent:#ea580c; }
    :root[data-theme="rose"] { color-scheme:light; --bg:#ffe3ef; --border:#f5a8c5; --fg:#4f1029; --muted:#8f4665; --hover:#ffc7dd; --accent:#db2777; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    * { box-sizing:border-box; }
    body { width:58px; height:100vh; margin:0; display:flex; flex-direction:column; align-items:center; gap:8px; padding:10px 0; overflow:hidden; border-right:1px solid var(--border); background:var(--bg); }
    .logo { width:38px; height:38px; object-fit:cover; border:1px solid var(--border); border-radius:11px; background:#111318; animation:logo-in .3s ease both; }
    .divider { width:30px; height:1px; margin:2px 0; background:var(--border); }
    button { width:40px; height:40px; display:grid; place-items:center; border:0; border-radius:12px; background:transparent; color:var(--muted); cursor:pointer; transition:background .15s, color .15s, transform .12s; }
    button:hover { background:var(--hover); color:var(--fg); }
    button:active { transform:scale(.9); }
    button svg { width:19px; height:19px; stroke:currentColor; stroke-width:1.7; fill:none; stroke-linecap:round; stroke-linejoin:round; }
    @keyframes rail-in { from { opacity:0; transform:translateX(-7px); } }
    @keyframes logo-in { from { opacity:0; transform:scale(.85); } }
    body > button { animation:rail-in .3s ease both; }
    body > button:nth-of-type(2) { animation-delay:.04s; }
    body > button:nth-of-type(3) { animation-delay:.08s; }
    body > button:nth-of-type(4) { animation-delay:.12s; }
    body > button:nth-of-type(5) { animation-delay:.16s; }
    body > button:nth-of-type(6) { animation-delay:.2s; }
    body > button:nth-of-type(7) { animation-delay:.24s; }
    body > button:nth-of-type(8) { animation-delay:.28s; }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
    .spacer { flex:1; }
    .new-tab { color:var(--accent); }
  </style>
</head>
<body>
  <img class="logo" src="__LOGO_DATA_URI__" alt="Acidify">
  <div class="divider"></div>
  <button title="Home" aria-label="Home" onclick="send('home')"><svg viewBox="0 0 24 24"><path d="m3 10 9-7 9 7v10a1 1 0 0 1-1 1h-5v-7H9v7H4a1 1 0 0 1-1-1z"/></svg></button>
  <button title="Open HTML file" aria-label="Open HTML file" onclick="send('open-html-file')"><svg viewBox="0 0 24 24"><path d="M7 3h7l5 5v13H7zM14 3v6h5M10 13h6m-6 4h6"/></svg></button>
  <button title="Bookmarks" aria-label="Bookmarks" onclick="send('toggle-panel','bookmarks')"><svg viewBox="0 0 24 24"><path d="M6 4.8A1.8 1.8 0 0 1 7.8 3h8.4A1.8 1.8 0 0 1 18 4.8V21l-6-4-6 4z"/></svg></button>
  <button title="History" aria-label="History" onclick="send('toggle-panel','history')"><svg viewBox="0 0 24 24"><path d="M4 11a8 8 0 1 1 2.3 5.7M4 5v6h6m2-2v4l2.5 1.5"/></svg></button>
  <button title="Settings" aria-label="Settings" onclick="send('toggle-panel','settings')"><svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/><path d="m19.4 15 .1.1 1 1.7-1.8 3-2-.5-.3.1-1 .6-.6 2h-3.6l-.6-2-1-.6-.3-.1-2 .5-1.8-3 1-1.7-.1-.3v-1.2l.1-.3-1-1.7 1.8-3 2 .5.3-.1 1-.6.6-2h3.6l.6 2 1 .6.3.1 2-.5 1.8 3-1 1.7.1.3v1.2Z" transform="translate(0 -1) scale(.94) translate(.75 .4)"/></svg></button>
  <button title="DevTools (F12)" aria-label="DevTools" onclick="send('toggle-devtools')"><svg viewBox="0 0 24 24"><path d="m8.5 8-4.5 4 4.5 4m7-8 4.5 4-4.5 4M13.5 4l-3 16"/></svg></button>
  <div class="spacer"></div>
  <button class="new-tab" title="New tab" aria-label="New tab" onclick="send('new-tab')"><svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg></button>
  <script>
    function send(action, value = '') { window.ipc.postMessage(JSON.stringify({ action, value })); }
    window.updateRail = theme => { document.documentElement.dataset.theme = theme; };
    window.addEventListener('keydown', event => {
      if (event.key === 'F11') {
        event.preventDefault(); send('toggle-fullscreen');
      } else if (event.key === 'F12' || (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'i')) {
        event.preventDefault(); send('toggle-devtools');
      }
    }, true);
  </script>
</body>
</html>"##;

const HOME_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__" data-provider="__SEARCH_PROVIDER__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Acidify Home</title>
  <style>
    :root { color-scheme:light; font-family:"Segoe UI",Inter,system-ui,sans-serif; --bg:#eef5e4; --card:#f8fbf3; --fg:#283321; --muted:#65745a; --border:#d1dfc2; --accent:#557d2e; --shadow:#344b2118; }
    :root[data-theme="white"] { color-scheme:light; --bg:#fff; --card:#fafafa; --fg:#282828; --muted:#777; --border:#e2e2e2; --accent:#557d35; --shadow:#00000010; }
    :root[data-theme="black"] { color-scheme:dark; --bg:#101113; --card:#17191c; --fg:#f3f3f3; --muted:#a0a3a9; --border:#33363b; --accent:#b7e359; --shadow:#00000040; }
    :root[data-theme="rainbow"] { color-scheme:light; --bg:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --card:#ffffffd9; --fg:#43224f; --muted:#7a557f; --border:#d8b4e2; --accent:#9333ea; --shadow:#7b2ff721; }
    :root[data-theme="ocean"] { color-scheme:light; --bg:#dceffe; --card:#f2f8ff; --fg:#0f2e4d; --muted:#4a6b8a; --border:#aed4f2; --accent:#0284c7; --shadow:#0369a114; }
    :root[data-theme="violet"] { color-scheme:dark; --bg:#17102e; --card:#231842; --fg:#f1ebff; --muted:#b3a6d9; --border:#46326e; --accent:#a78bfa; --shadow:#00000045; }
    :root[data-theme="sunset"] { color-scheme:light; --bg:#ffecd2; --card:#fff6e8; --fg:#4a2410; --muted:#8a5530; --border:#f2c184; --accent:#ea580c; --shadow:#9a4a0814; }
    :root[data-theme="rose"] { color-scheme:light; --bg:#ffe8f1; --card:#fff5f9; --fg:#4f1029; --muted:#8f4665; --border:#f7b1cb; --accent:#db2777; --shadow:#be185d12; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    :root[data-theme="acid-green"] { color-scheme:light; --bg:#e3f8c2; --card:#f4ffdf; --fg:#24351a; --muted:#58703e; --border:#b3d77d; --accent:#4d9b16; --shadow:#33551c18; }
    :root[data-theme="fire"] { color-scheme:light; --bg:#ffe7d1; --card:#fff4e9; --fg:#422118; --muted:#88543e; --border:#efbd9a; --accent:#df432d; --shadow:#5b211818; }
    * { box-sizing:border-box; }
    body { min-height:100vh; margin:0; display:grid; place-items:center; padding:36px 22px; background:var(--bg); color:var(--fg); }
    main { width:min(650px,100%); margin-top:-28px; text-align:center; }
    .logo { width:92px; height:92px; margin:0 auto 19px; display:block; object-fit:cover; border:1px solid var(--border); border-radius:25px; background:#111318; box-shadow:0 12px 34px var(--shadow); }
    h1 { margin:0; font-size:30px; letter-spacing:-1px; font-weight:720; }
    .tagline { margin:8px 0 26px; color:var(--muted); font-size:13px; }
    form { height:58px; display:flex; align-items:center; gap:12px; padding:0 7px 0 18px; border:1px solid var(--border); border-radius:18px; background:var(--card); box-shadow:0 8px 26px var(--shadow); transition:border-color .15s, box-shadow .15s; }
    form:focus-within { border-color:var(--accent); box-shadow:0 0 0 4px color-mix(in srgb,var(--accent) 13%,transparent),0 8px 26px var(--shadow); }
    .search-icon { width:19px; height:19px; flex:none; color:var(--muted); }
    .search-icon svg { width:100%; height:100%; stroke:currentColor; stroke-width:1.8; fill:none; stroke-linecap:round; }
    input { min-width:0; flex:1; border:0; outline:0; background:transparent; color:var(--fg); font:14px "Segoe UI",system-ui,sans-serif; }
    input::placeholder { color:var(--muted); }
    button { width:43px; height:43px; flex:none; display:grid; place-items:center; border:0; border-radius:13px; background:var(--accent); color:white; cursor:pointer; }
    button:hover { filter:brightness(1.08); }
    button svg { width:19px; height:19px; stroke:currentColor; stroke-width:2; fill:none; stroke-linecap:round; stroke-linejoin:round; }
    .provider { margin-top:15px; color:var(--muted); font-size:11px; }
    .hint { margin-top:72px; color:var(--muted); font-size:10px; opacity:.8; }
    @keyframes home-in { from { opacity:0; transform:translateY(10px); } }
    main > * { animation: home-in .45s cubic-bezier(.2,.7,.3,1) both; }
    main > :nth-child(2) { animation-delay:.05s; } main > :nth-child(3) { animation-delay:.09s; } main > :nth-child(4) { animation-delay:.13s; } main > :nth-child(5) { animation-delay:.17s; } main > :nth-child(6) { animation-delay:.21s; }
    .logo { transition: transform .25s ease; }
    .logo:hover { transform: translateY(-3px) rotate(-2deg); }
    button { transition: transform .12s, filter .15s; }
    button:active { transform: scale(.94); }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
  </style>
</head>
<body>
  <main>
    <img class="logo" src="__LOGO_DATA_URI__" alt="">
    <h1>A fresh place to start</h1>
    <p class="tagline">Search the web with Acidify.</p>
    <form id="home-search">
      <span class="search-icon" aria-hidden="true"><svg viewBox="0 0 24 24"><circle cx="10.8" cy="10.8" r="6.8"/><path d="m16 16 5 5"/></svg></span>
      <input id="home-query" type="search" placeholder="What would you like to find?" autocomplete="off" autofocus aria-label="Search the web">
      <button type="submit" aria-label="Search"><svg viewBox="0 0 24 24"><path d="M5 12h14m-6-6 6 6-6 6"/></svg></button>
    </form>
    <p class="provider" id="provider-name"></p>
    <p class="hint">Tip: enter a web address in the bar above to go straight to a site.</p>
  </main>
  <script>
    const engines = {
      duckduckgo: ['DuckDuckGo', 'https://duckduckgo.com/?q='],
      startpage: ['Startpage', 'https://www.startpage.com/sp/search?query='],
      brave: ['Brave Search', 'https://search.brave.com/search?q='],
      yahoo: ['Yahoo', 'https://search.yahoo.com/search?p=']
    };
    const provider = document.documentElement.dataset.provider;
    document.getElementById('provider-name').textContent = 'Searching with ' + engines[provider][0];
    document.getElementById('home-search').addEventListener('submit', event => {
      event.preventDefault();
      const query = document.getElementById('home-query').value.trim();
      if (query) window.location.href = engines[provider][1] + encodeURIComponent(query);
    });
  </script>
</body>
</html>"##;

const HELP_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__" data-provider="__SEARCH_PROVIDER__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Acidify Help</title>
  <style>
    :root { color-scheme:light; font-family:"Segoe UI",Inter,system-ui,sans-serif; --bg:#eef5e4; --card:#f8fbf3; --fg:#283321; --muted:#65745a; --border:#d1dfc2; --accent:#557d2e; }
    :root[data-theme="white"] { color-scheme:light; --bg:#fff; --card:#fafafa; --fg:#282828; --muted:#777; --border:#e2e2e2; --accent:#557d35; }
    :root[data-theme="black"] { color-scheme:dark; --bg:#101113; --card:#17191c; --fg:#f3f3f3; --muted:#a0a3a9; --border:#33363b; --accent:#b7e359; }
    :root[data-theme="rainbow"] { color-scheme:light; --bg:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --card:#ffffffd9; --fg:#43224f; --muted:#7a557f; --border:#d8b4e2; --accent:#9333ea; }
    :root[data-theme="ocean"] { color-scheme:light; --bg:#dceffe; --card:#f2f8ff; --fg:#0f2e4d; --muted:#4a6b8a; --border:#aed4f2; --accent:#0284c7; }
    :root[data-theme="violet"] { color-scheme:dark; --bg:#17102e; --card:#231842; --fg:#f1ebff; --muted:#b3a6d9; --border:#46326e; --accent:#a78bfa; }
    :root[data-theme="sunset"] { color-scheme:light; --bg:#ffecd2; --card:#fff6e8; --fg:#4a2410; --muted:#8a5530; --border:#f2c184; --accent:#ea580c; }
    :root[data-theme="rose"] { color-scheme:light; --bg:#ffe8f1; --card:#fff5f9; --fg:#4f1029; --muted:#8f4665; --border:#f7b1cb; --accent:#db2777; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    :root[data-theme="acid-green"] { color-scheme:light; --bg:#e3f8c2; --card:#f4ffdf; --fg:#24351a; --muted:#58703e; --border:#b3d77d; --accent:#4d9b16; }
    :root[data-theme="fire"] { color-scheme:light; --bg:#ffe7d1; --card:#fff4e9; --fg:#422118; --muted:#88543e; --border:#efbd9a; --accent:#df432d; }
    * { box-sizing:border-box; }
    body { min-height:100vh; margin:0; padding:48px 24px; background:var(--bg); color:var(--fg); }
    main { width:min(760px,100%); margin:0 auto; }
    .brand { margin-bottom:26px; color:var(--accent); font-size:12px; font-weight:750; letter-spacing:2px; text-transform:uppercase; }
    h1 { margin:0; font-size:34px; letter-spacing:-1px; }
    .intro { margin:10px 0 27px; color:var(--muted); font-size:14px; line-height:1.65; }
    section { margin:12px 0; padding:18px 20px; border:1px solid var(--border); border-radius:15px; background:var(--card); }
    h2 { margin:0 0 8px; font-size:16px; }
    p { margin:0; color:var(--muted); font-size:13px; line-height:1.7; }
    kbd { padding:2px 6px; border:1px solid var(--border); border-radius:5px; color:var(--fg); font:11px "Segoe UI",system-ui,sans-serif; }
    a { color:var(--accent); }
    @keyframes help-in { from { opacity:0; transform:translateY(8px); } }
    main > * { animation: help-in .4s ease both; }
    main > :nth-child(2) { animation-delay:.03s; } main > :nth-child(3) { animation-delay:.06s; } main > :nth-child(4) { animation-delay:.09s; } main > :nth-child(5) { animation-delay:.12s; } main > :nth-child(6) { animation-delay:.15s; } main > :nth-child(7) { animation-delay:.18s; }
    section { transition: transform .18s ease, box-shadow .18s ease; }
    section:hover { transform: translateY(-2px); box-shadow: 0 8px 22px #00000012; }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
  </style>
</head>
<body>
  <main>
    <div class="brand">Acidify Browser</div>
    <h1>How can we help?</h1>
    <p class="intro">This help page is built into Acidify. Type <strong>acidify.help</strong> in the address bar any time to come back here.</p>
    <section><h2>Search or open a website</h2><p>Type a search or a web address into the top bar. Use its drop-down to choose DuckDuckGo, Startpage, Brave Search, or Yahoo. Your start page also has a search box.</p></section>
    <section><h2>Open an HTML file</h2><p>Choose the file button on the left vertical bar, then pick a file ending in .html or .htm. Acidify will show it in the current tab.</p></section>
    <section><h2>Tabs and pages</h2><p>Use the tab row to switch pages and the plus button to open a tab. Back, forward, and refresh are beside the address bar. Keyboard shortcuts include <kbd>Ctrl</kbd>+<kbd>L</kbd> for the address bar, <kbd>Ctrl</kbd>+<kbd>T</kbd> for a new tab, <kbd>Ctrl</kbd>+<kbd>W</kbd> to close a tab, <kbd>Ctrl</kbd>+<kbd>R</kbd> to refresh, and <kbd>Alt</kbd>+<kbd>←</kbd> / <kbd>Alt</kbd>+<kbd>→</kbd> to move through pages.</p></section>
    <section><h2>Bookmarks and history</h2><p>Choose Save near the address bar to add or remove a bookmark. Open the bookmark and history buttons in the left bar to see your saved pages and recent visits.</p></section>
    <section><h2>Appearance and proxy</h2><p>Open Settings from the left bar to choose Light green, Acid green, Fire orange &amp; red, Black, White, Rainbow, Ocean blue, Violet night, Sunset, or Rose. You can also set an HTTP CONNECT or SOCKS5 proxy using its server and port. Saving a proxy change reloads open tabs. Proxy sign-in details are not supported.</p></section>
    <section><h2>DevTools: see the page&apos;s code</h2><p>Press <kbd>F12</kbd> or <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd>, or use the DevTools button, to dock a DevTools panel under the page. The <strong>Source</strong> tab shows the current page&apos;s HTML with line numbers — search it, copy it, or save it as an .html file. The <strong>Console</strong> tab shows messages the page logged and lets you run JavaScript in the page. <strong>Resources</strong> lists the page&apos;s scripts, stylesheets, and images, and can load their code into Source. The <strong>Native inspector</strong> button opens the built-in WebView2 inspector for the tab.</p></section>
    <section><h2>DLL plugins</h2><p>Drop plugin <code>.dll</code> files into the <code>dlls</code> folder next to Acidify (or <code>%APPDATA%\\AcidifyBrowser\\dlls</code>), then open DevTools → <strong>Plugins (DLLs)</strong> → Rescan folders. Acidify lists each DLL and can send it a JSON command. A sample plugin (<code>acidify_sample_plugin.dll</code>) ships in the dlls folder — try sending it <code>{"command":"ping"}</code>. Only load DLLs you trust: they run inside Acidify. See <code>dlls/README.md</code> for how to write one.</p></section>
    <section><h2>Need more help?</h2><p>Try searching the web with your selected search engine, or type a website address into the top bar.</p></section>
  </main>
</body>
</html>"##;

const ERROR_PAGE_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="__THEME__">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Connection problem — Acidify Browser</title>
  <style>
    :root { color-scheme:light; font-family:"Segoe UI",Inter,system-ui,sans-serif; --bg:#eef5e4; --card:#f8fbf3; --fg:#283321; --muted:#65745a; --border:#d1dfc2; --accent:#557d2e; }
    :root[data-theme="white"] { color-scheme:light; --bg:#fff; --card:#fafafa; --fg:#282828; --muted:#777; --border:#e2e2e2; --accent:#557d35; }
    :root[data-theme="black"] { color-scheme:dark; --bg:#101113; --card:#17191c; --fg:#f3f3f3; --muted:#a0a3a9; --border:#33363b; --accent:#b7e359; }
    :root[data-theme="rainbow"] { color-scheme:light; --bg:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --card:#ffffffd9; --fg:#43224f; --muted:#7a557f; --border:#d8b4e2; --accent:#9333ea; }
    :root[data-theme="ocean"] { color-scheme:light; --bg:#dceffe; --card:#f2f8ff; --fg:#0f2e4d; --muted:#4a6b8a; --border:#aed4f2; --accent:#0284c7; }
    :root[data-theme="violet"] { color-scheme:dark; --bg:#17102e; --card:#231842; --fg:#f1ebff; --muted:#b3a6d9; --border:#46326e; --accent:#a78bfa; }
    :root[data-theme="sunset"] { color-scheme:light; --bg:#ffecd2; --card:#fff6e8; --fg:#4a2410; --muted:#8a5530; --border:#f2c184; --accent:#ea580c; }
    :root[data-theme="rose"] { color-scheme:light; --bg:#ffe8f1; --card:#fff5f9; --fg:#4f1029; --muted:#8f4665; --border:#f7b1cb; --accent:#db2777; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    :root[data-theme="acid-green"] { color-scheme:light; --bg:#e3f8c2; --card:#f4ffdf; --fg:#24351a; --muted:#58703e; --border:#b3d77d; --accent:#4d9b16; }
    :root[data-theme="fire"] { color-scheme:light; --bg:#ffe7d1; --card:#fff4e9; --fg:#422118; --muted:#88543e; --border:#efbd9a; --accent:#df432d; }
    * { box-sizing:border-box; }
    body { min-height:100vh; margin:0; padding:28px; display:grid; place-items:center; background:var(--bg); color:var(--fg); }
    main { width:min(620px,100%); padding:36px 34px; border:1px solid var(--border); border-radius:22px; background:var(--card); box-shadow:0 18px 55px #00000012; text-align:center; }
    .warning { display:block; width:94px; height:94px; margin:0 auto 20px; object-fit:contain; }
    .brand { margin:0 0 9px; color:var(--accent); font-size:10px; font-weight:750; letter-spacing:2px; text-transform:uppercase; }
    h1 { margin:0; font-size:26px; letter-spacing:-.7px; }
    .message { margin:12px 0 22px; color:var(--muted); font-size:13px; line-height:1.7; overflow-wrap:anywhere; }
    code { color:var(--fg); font:12px ui-monospace,Consolas,monospace; }
    .actions { display:flex; flex-wrap:wrap; justify-content:center; gap:9px; }
    .actions a { min-height:40px; padding:11px 15px; border:1px solid var(--border); border-radius:11px; color:var(--fg); font-size:12px; font-weight:650; text-decoration:none; overflow-wrap:anywhere; }
    .actions a.primary { border-color:var(--accent); background:var(--accent); color:white; }
    .actions a:hover { filter:brightness(1.06); }
    @keyframes card-in { from { opacity:0; transform:translateY(14px) scale(.98); } }
    @keyframes warning-pop { from { opacity:0; transform:scale(.6) rotate(-8deg); } }
    main { animation: card-in .4s cubic-bezier(.2,.7,.3,1) both; }
    .warning { animation: warning-pop .5s cubic-bezier(.2,.8,.3,1.4) both .1s; }
    .actions a { transition: transform .12s, filter .15s; }
    .actions a:hover { transform: translateY(-1px); }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
  </style>
</head>
<body>
  <main>
    <img class="warning" src="__WARNING_IMAGE__" alt="Warning">
    <p class="brand">Acidify Browser</p>
    <h1>Something doesn't look right</h1>
    <p class="message">__ERROR_MESSAGE__</p>
    <nav class="actions" aria-label="Connection options">__ERROR_ACTIONS__</nav>
  </main>
</body>
</html>"##;

const PANEL_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    :root { color-scheme: dark; font-family: "Segoe UI", Inter, system-ui, sans-serif; background: var(--page); color: var(--fg); --page:#17191f; --surface:#111318; --raised:#202229; --hover:#24272e; --border:#30333a; --line:#2b2e35; --fg:#f3f1ed; --muted:#9296a0; --faint:#858a94; --accent:#aeca6d; --active:#292d34; --badge:#202229; }
    :root[data-theme="light-green"] { color-scheme: light; --page:#f1f5e9; --surface:#e8efdf; --raised:#f8faf5; --hover:#e4ecd9; --border:#d3dfc6; --line:#dce5d2; --fg:#283321; --muted:#5f6958; --faint:#707a69; --accent:#648b39; --active:#dce9cf; --badge:#e8efdf; }
    :root[data-theme="acid-green"] { color-scheme:light; --page:#e8f8cf; --surface:#d9efb5; --raised:#f5ffe8; --hover:#d5efad; --border:#b3d77d; --line:#d3eab0; --fg:#24351a; --muted:#4b6335; --faint:#607a47; --accent:#4d9b16; --active:#d2eca7; --badge:#e0f2c2; }
    :root[data-theme="fire"] { color-scheme:light; --page:#fff0e2; --surface:#ffe2ca; --raised:#fff6ed; --hover:#ffd9bb; --border:#efbd9a; --line:#f3d1b7; --fg:#422118; --muted:#80503c; --faint:#916450; --accent:#df432d; --active:#ffddc2; --badge:#ffe7d4; }
    :root[data-theme="white"] { color-scheme: light; --page:#ffffff; --surface:#f2f2f2; --raised:#f8f8f8; --hover:#efefef; --border:#dddddd; --line:#e8e8e8; --fg:#282828; --muted:#686868; --faint:#777777; --accent:#557d35; --active:#e7e7e7; --badge:#f2f2f2; }
    :root[data-theme="black"] { --page:#101113; --surface:#08090a; --raised:#1c1d20; --hover:#252629; --border:#34363a; --line:#2b2c30; --fg:#f3f3f3; --muted:#a0a3a9; --faint:#858991; --accent:#b7e359; --active:#232529; --badge:#1b1d20; }
    :root[data-theme="rainbow"] { color-scheme:light; --page:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --surface:#ffffff9e; --raised:#ffffffe0; --hover:#ffffffb3; --border:#d8b4e2; --line:#e7c8ef; --fg:#43224f; --muted:#7a557f; --faint:#96699e; --accent:#9333ea; --active:#ffffffcc; --badge:#ffffffb3; }
    :root[data-theme="ocean"] { color-scheme:light; --page:#e8f2fc; --surface:#d9ebfa; --raised:#f4f9ff; --hover:#d3e8fa; --border:#aed4f2; --line:#c4def6; --fg:#0f2e4d; --muted:#4a6b8a; --faint:#5d7f9c; --accent:#0284c7; --active:#cfe6fb; --badge:#e2f0fd; }
    :root[data-theme="violet"] { color-scheme:dark; --page:#1b1338; --surface:#120b28; --raised:#261a4a; --hover:#2f2160; --border:#46326e; --line:#382a5e; --fg:#f1ebff; --muted:#b3a6d9; --faint:#9688bd; --accent:#c4b5fd; --active:#33255f; --badge:#241844; }
    :root[data-theme="sunset"] { color-scheme:light; --page:#fff0dd; --surface:#ffe3c2; --raised:#fff8ee; --hover:#ffdcb3; --border:#f2c184; --line:#f8d2a6; --fg:#4a2410; --muted:#8a5530; --faint:#9c6a44; --accent:#ea580c; --active:#ffdfc0; --badge:#ffe9d2; }
    :root[data-theme="rose"] { color-scheme:light; --page:#fff0f6; --surface:#ffdfee; --raised:#fff8fb; --hover:#ffd3e4; --border:#f7b1cb; --line:#fad0e0; --fg:#4f1029; --muted:#8f4665; --faint:#a15d78; --accent:#db2777; --active:#ffd9e9; --badge:#ffe3ef; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    * { box-sizing: border-box; }
    body { margin: 0; padding: 21px 17px 24px; min-height: 100vh; background: var(--page); border-right: 1px solid var(--border); }
    .heading { display: flex; align-items: flex-start; justify-content: space-between; margin-bottom: 17px; }
    .eyebrow { margin: 1px 0 5px; color: var(--accent); font-size: 9px; font-weight: 750; letter-spacing: 1.5px; text-transform: uppercase; }
    h1 { margin: 0; font-size: 18px; font-weight: 680; letter-spacing: -.3px; }
    button, select, input { font: inherit; }
    button { color: inherit; cursor: pointer; border: 0; }
    .close { width: 29px; height: 29px; border-radius: 9px; background: var(--raised); color: var(--muted); font-size: 17px; }
    .close:hover { background: var(--hover); color: var(--fg); }
    .tabs { height: 35px; padding: 3px; display: flex; gap: 4px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); margin-bottom: 15px; }
    .tab { flex: 1; border-radius: 7px; background: transparent; color: var(--muted); font-size: 10px; font-weight: 650; }
    .tab.active { background: var(--active); color: var(--accent); }
    .list { display: flex; flex-direction: column; gap: 5px; }
    .row { width: 100%; min-width: 0; display: flex; align-items: center; gap: 9px; padding: 10px 8px; border-radius: 10px; background: transparent; text-align: left; }
    .row:hover { background: var(--hover); }
    .row-open { min-width: 0; flex: 1; display: flex; align-items: center; gap: 9px; padding: 0; border-radius: 7px; background: transparent; text-align: left; }
    .row-open:hover { background: transparent; }
    .badge { width: 27px; height: 27px; flex: none; display: grid; place-items: center; border: 1px solid var(--border); border-radius: 8px; background: var(--badge); color: var(--accent); font-size: 11px; font-weight: 700; }
    .text { min-width: 0; flex: 1; }
    .title { display: block; overflow: hidden; color: var(--fg); font-size: 11px; font-weight: 630; text-overflow: ellipsis; white-space: nowrap; }
    .url, .time { display: block; margin-top: 4px; overflow: hidden; color: var(--faint); font-size: 10px; text-overflow: ellipsis; white-space: nowrap; }
    .remove { width: 23px; height: 25px; flex: none; border-radius: 7px; background: transparent; color: var(--muted); font-size: 16px; }
    .remove:hover { background: var(--hover); color: #b34d45; }
    .empty { margin-top: 18px; padding: 16px 12px; border: 1px dashed var(--border); border-radius: 11px; color: var(--muted); font-size: 11px; line-height: 1.6; text-align: center; }
    .setting-card { padding: 14px 12px; margin-bottom: 11px; border: 1px solid var(--border); border-radius: 12px; background: var(--raised); }
    .setting-label { display: block; margin-bottom: 8px; color: var(--fg); font-size: 11px; font-weight: 650; }
    select { width: 100%; height: 36px; padding: 0 10px; border: 1px solid var(--border); border-radius: 9px; outline: 0; background: var(--surface); color: var(--fg); font-size: 11px; }
    .sleep-choice { display: flex; align-items: flex-start; gap: 9px; }
    .sleep-choice input { margin: 2px 0 0; accent-color: var(--accent); }
    .proxy-fields { display:grid; grid-template-columns:minmax(0,1fr) 86px; gap:8px; margin-top:10px; }
    .proxy-fields input { min-width:0; height:36px; padding:0 10px; border:1px solid var(--border); border-radius:9px; outline:0; background:var(--surface); color:var(--fg); font-size:11px; }
    .sleep-choice strong { display: block; color: var(--fg); font-size: 11px; }
    .sleep-choice small, .hint { display: block; margin-top: 5px; color: var(--muted); font-size: 10px; line-height: 1.5; }
    .save { width: 100%; height: 37px; border-radius: 10px; background: #688b3d; color: white; font-size: 11px; font-weight: 700; }
    .save:hover { background: #789d49; }
    @keyframes panel-in { from { opacity:0; transform:translateY(5px); } }
    .row, .setting-card, .empty { animation: panel-in .2s ease both; }
    .row:nth-child(2) { animation-delay: .02s; } .row:nth-child(3) { animation-delay: .04s; } .row:nth-child(4) { animation-delay: .06s; } .row:nth-child(5) { animation-delay: .08s; } .row:nth-child(6) { animation-delay: .1s; } .row:nth-child(7) { animation-delay: .12s; } .row:nth-child(8) { animation-delay: .14s; }
    .tab, .close, .row, .remove, .save, select { transition: background .15s, color .15s, border-color .15s, transform .1s, box-shadow .15s; }
    .save:active, .close:active { transform: scale(.97); }
    select:focus, .proxy-fields input:focus { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 12%, transparent); }
    body { transition: background-color .25s ease, color .25s ease; }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
  </style>
</head>
<body>
  <header class="heading"><div><p class="eyebrow">YOUR LIBRARY</p><h1 id="title">Bookmarks</h1></div><button class="close" aria-label="Close panel" onclick="send('close-panel')">×</button></header>
  <nav class="tabs" aria-label="Library sections">
    <button id="tab-bookmarks" class="tab" onclick="send('toggle-panel','bookmarks')">Bookmarks</button>
    <button id="tab-history" class="tab" onclick="send('toggle-panel','history')">History</button>
    <button id="tab-settings" class="tab" onclick="send('toggle-panel','settings')">Settings</button>
  </nav>
  <main id="items" class="list"></main>
  <script>
    function send(action, value = '') { window.ipc.postMessage(JSON.stringify({ action, value })); }
    window.updatePanel = state => {
      document.documentElement.dataset.theme = state.theme;
      const isBookmarks = state.mode === 'bookmarks';
      const isHistory = state.mode === 'history';
      const isSettings = state.mode === 'settings';
      document.getElementById('title').textContent = isSettings ? 'Settings' : isBookmarks ? 'Bookmarks' : 'History';
      document.getElementById('tab-bookmarks').classList.toggle('active', isBookmarks);
      document.getElementById('tab-history').classList.toggle('active', isHistory);
      document.getElementById('tab-settings').classList.toggle('active', isSettings);
      const items = document.getElementById('items'); items.replaceChildren();
      if (isSettings) {
        const form = document.createElement('div');
        form.innerHTML = `<div class="setting-card"><label class="setting-label" for="theme-choice">Browser theme</label><select id="theme-choice"><option value="light-green">Light green</option><option value="acid-green">Acid green</option><option value="fire">Fire: orange &amp; red</option><option value="black">Black</option><option value="white">White</option><option value="rainbow">Rainbow</option><option value="ocean">Ocean blue</option><option value="violet">Violet night</option><option value="sunset">Sunset</option><option value="rose">Rose</option></select></div><div class="setting-card"><label class="setting-label" for="engine-choice">Search engine</label><select id="engine-choice"><option value="duckduckgo">DuckDuckGo</option><option value="startpage">Startpage</option><option value="brave">Brave Search</option><option value="yahoo">Yahoo</option></select></div><div class="setting-card"><label class="sleep-choice"><input id="sleep-choice" type="checkbox"><span><strong>Sleep inactive tabs</strong><small>Pause media when you switch away. Off keeps tabs awake, which is the default.</small></span></label></div><div class="setting-card"><label class="sleep-choice"><input id="proxy-enabled" type="checkbox"><span><strong>Use a proxy</strong><small>Enter the proxy server address and port. HTTP CONNECT and SOCKS5 are supported.</small></span></label><div class="proxy-fields"><select id="proxy-type" aria-label="Proxy type"><option value="http">HTTP</option><option value="socks5">SOCKS5</option></select><input id="proxy-port" type="number" min="1" max="65535" step="1" placeholder="Port" aria-label="Proxy port"></div><div class="proxy-fields"><input id="proxy-host" type="text" placeholder="Proxy server, such as localhost" aria-label="Proxy server"><span></span></div><span class="hint">Saving proxy changes reloads open tabs so they use the new connection.</span></div><button class="save" id="save-settings">Save settings</button><span class="hint">Your choices are saved for the next time you open Acidify.</span>`;
        items.append(form);
        document.getElementById('theme-choice').value = state.theme;
        document.getElementById('theme-choice').onchange = event => send('change-theme', event.target.value);
        document.getElementById('engine-choice').value = state.search_provider;
        document.getElementById('engine-choice').onchange = event => send('change-search-provider', event.target.value);
        document.getElementById('sleep-choice').checked = state.sleep_inactive_tabs;
        document.getElementById('proxy-enabled').checked = state.proxy_enabled;
        document.getElementById('proxy-type').value = state.proxy_type;
        document.getElementById('proxy-host').value = state.proxy_host;
        document.getElementById('proxy-port').value = state.proxy_port;
        document.getElementById('proxy-host').required = state.proxy_enabled;
        document.getElementById('proxy-port').required = state.proxy_enabled;
        document.getElementById('proxy-enabled').onchange = event => {
          document.getElementById('proxy-host').required = event.target.checked;
          document.getElementById('proxy-port').required = event.target.checked;
        };
        document.getElementById('save-settings').onclick = () => {
          const proxyEnabled = document.getElementById('proxy-enabled').checked;
          const host = document.getElementById('proxy-host');
          const port = document.getElementById('proxy-port');
          host.setCustomValidity(host.value.trim() && !/^[A-Za-z0-9._:%\[\]-]+$/.test(host.value.trim()) ? 'Enter a host name or IP address.' : '');
          if (proxyEnabled && (!host.reportValidity() || !port.reportValidity())) return;
          send('save-settings', JSON.stringify({
            theme: document.getElementById('theme-choice').value,
            sleep_inactive_tabs: document.getElementById('sleep-choice').checked,
            search_provider: document.getElementById('engine-choice').value,
            proxy_enabled: proxyEnabled,
            proxy_type: document.getElementById('proxy-type').value,
            proxy_host: host.value.trim(),
            proxy_port: port.value
          }));
        };
        return;
      }
      const entries = isBookmarks ? state.bookmarks : state.history;
      if (!entries.length) {
        const empty = document.createElement('div'); empty.className = 'empty';
        empty.textContent = isBookmarks ? 'Your saved pages will show up here. Use Save on any page to add one.' : 'Pages you visit will show up here.';
        items.append(empty); return;
      }
      entries.forEach(entry => {
        const row = document.createElement('div'); row.className = 'row';
        const open = document.createElement('button'); open.className = 'row-open';
        const badge = document.createElement('span'); badge.className = 'badge'; badge.textContent = (entry.title || entry.url).charAt(0).toUpperCase();
        const text = document.createElement('span'); text.className = 'text';
        const title = document.createElement('span'); title.className = 'title'; title.textContent = entry.title || entry.url;
        const url = document.createElement('span'); url.className = isBookmarks ? 'url' : 'time'; url.textContent = isBookmarks ? entry.url : new Date(entry.visited_at * 1000).toLocaleString();
        text.append(title, url); open.append(badge, text); open.onclick = () => send('open-item', entry.url); row.append(open);
        if (isBookmarks) { const remove = document.createElement('button'); remove.className = 'remove'; remove.title = 'Remove bookmark'; remove.setAttribute('aria-label', 'Remove bookmark'); remove.textContent = '×'; remove.onclick = () => send('remove-bookmark', entry.url); row.append(remove); }
        items.append(row);
      });
    };
    window.addEventListener('keydown', event => {
      if (event.key === 'F11') { event.preventDefault(); send('toggle-fullscreen'); }
    }, true);
  </script>
</body>
</html>"##;

const SETUP_HTML: &str = r##"<!doctype html>
<html lang="en" data-theme="light-green">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    :root { color-scheme: light; font-family: "Segoe UI", Inter, system-ui, sans-serif; --page:#dfedcc; --card:#f5f9ef; --fg:#283321; --muted:#56634d; --border:#c9d9b8; --accent:#557d2e; background:var(--page); color:var(--fg); }
    :root[data-theme="black"] { color-scheme:dark; --page:#08090a; --card:#151619; --fg:#f3f3f3; --muted:#a0a3a9; --border:#34363a; --accent:#b7e359; }
    :root[data-theme="rainbow"] { color-scheme:light; --page:linear-gradient(115deg,#ffd6e7,#fff3b0 30%,#b8f1cc 55%,#a8d8ff 80%,#e3b8ff); --card:#ffffffe0; --fg:#43224f; --muted:#7a557f; --border:#d8b4e2; --accent:#9333ea; }
    :root[data-theme="ocean"] { color-scheme:light; --page:#d7eafe; --card:#f2f8ff; --fg:#0f2e4d; --muted:#4a6b8a; --border:#aed4f2; --accent:#0284c7; }
    :root[data-theme="violet"] { color-scheme:dark; --page:#150e29; --card:#231842; --fg:#f1ebff; --muted:#b3a6d9; --border:#46326e; --accent:#a78bfa; }
    :root[data-theme="sunset"] { color-scheme:light; --page:#ffe7c2; --card:#fff6e8; --fg:#4a2410; --muted:#8a5530; --border:#f2c184; --accent:#ea580c; }
    :root[data-theme="rose"] { color-scheme:light; --page:#ffe3ef; --card:#fff5f9; --fg:#4f1029; --muted:#8f4665; --border:#f7b1cb; --accent:#db2777; }
    :root[data-theme="rainbow"] body { background-image:linear-gradient(115deg,#ffd6e7,#fff0b3,#c2f5d0,#b3d9ff,#e7c6ff,#ffd6e7); background-size:280% 280%; animation:acid-rainbow 16s ease infinite; }
    @keyframes acid-rainbow { 0%,100% { background-position:0% 50%; } 50% { background-position:100% 50%; } } @media (prefers-reduced-motion: reduce) { :root[data-theme="rainbow"] body { animation:none; } }
    :root[data-theme="white"] { color-scheme:light; --page:#fff; --card:#fafafa; --fg:#282828; --muted:#686868; --border:#ddd; --accent:#557d35; }
    :root[data-theme="acid-green"] { color-scheme:light; --page:#dff7b5; --card:#f1ffdb; --fg:#24351a; --muted:#4b6335; --border:#a6d16e; --accent:#4d9b16; }
    :root[data-theme="fire"] { color-scheme:light; --page:#ffe1c4; --card:#fff1e2; --fg:#422118; --muted:#80503c; --border:#efb48c; --accent:#e64b2e; }
    * { box-sizing:border-box; }
    body { margin:0; min-height:100vh; display:grid; place-items:center; padding:30px; background:var(--page); color:var(--fg); }
    .setup { width:min(570px,100%); padding:32px; border:1px solid var(--border); border-radius:20px; background:var(--card); box-shadow:0 22px 70px #00000014; }
    .brand { display:flex; align-items:center; gap:12px; margin-bottom:25px; }
    .brand img { width:44px; height:44px; border-radius:12px; object-fit:cover; background:#111318; }
    .brand strong { font-size:15px; }
    .brand small { display:block; margin-top:3px; color:var(--muted); font-size:10px; letter-spacing:1px; }
    h1 { margin:0 0 8px; font-size:27px; letter-spacing:-.7px; }
    .intro { margin:0 0 24px; color:var(--muted); font-size:13px; line-height:1.6; }
    .label { display:block; margin:18px 0 9px; font-size:12px; font-weight:700; }
    .themes { display:grid; grid-template-columns:repeat(3,1fr); gap:9px; }
    .theme { min-height:72px; padding:12px; border:1px solid var(--border); border-radius:11px; background:var(--page); color:var(--fg); text-align:left; }
    .theme.selected { border:2px solid var(--accent); padding:11px; box-shadow:0 0 0 3px color-mix(in srgb,var(--accent) 12%,transparent); }
    .swatch { display:block; width:22px; height:22px; margin-bottom:7px; border:1px solid #7773; border-radius:7px; }
    .theme-name { font-size:11px; font-weight:650; }
    .sleep { display:flex; gap:11px; align-items:flex-start; padding:14px; border:1px solid var(--border); border-radius:11px; background:var(--page); }
    .sleep input { margin:2px 0 0; accent-color:var(--accent); }
    .sleep strong { font-size:12px; }
    .sleep small { display:block; margin-top:5px; color:var(--muted); font-size:11px; line-height:1.5; }
    .actions { display:flex; flex-wrap:wrap; gap:9px; margin-top:24px; }
    button { font:inherit; cursor:pointer; }
    .continue { flex:1; min-width:170px; height:42px; border:0; border-radius:11px; background:#6d913f; color:white; font-size:12px; font-weight:750; }
    .continue:hover { background:#789d49; }
    .defaults { height:42px; padding:0 14px; border:1px solid var(--border); border-radius:11px; background:transparent; color:var(--fg); font-size:11px; font-weight:650; }
    .defaults:hover { background:var(--page); }
    @keyframes setup-in { from { opacity:0; transform:translateY(16px) scale(.98); } }
    @keyframes theme-pop { 50% { transform:scale(1.03); } }
    .setup { animation: setup-in .45s cubic-bezier(.2,.7,.3,1) both; }
    .theme { transition: transform .15s ease, box-shadow .15s ease, border-color .15s ease; }
    .theme:hover { transform: translateY(-2px); }
    .theme.selected { animation: theme-pop .28s ease; }
    .continue, .defaults { transition: transform .12s, background .15s; }
    .continue:active, .defaults:active { transform: scale(.97); }
    @media (prefers-reduced-motion: reduce) { *, *::before, *::after { animation:none !important; transition:none !important; } }
    @media(max-width:520px) { body { padding:14px; } .setup { padding:23px 19px; } h1 { font-size:23px; } }
  </style>
</head>
<body>
  <main class="setup">
    <div class="brand"><img src="__LOGO_DATA_URI__" alt=""><div><strong>acidify</strong><small>BROWSER</small></div></div>
    <h1>Make it yours</h1>
    <p class="intro">Choose how Acidify looks and how it handles tabs while you browse. You can change these any time in Settings.</p>
    <label class="label">Choose a theme</label>
    <div class="themes" role="group" aria-label="Browser theme">
      <button class="theme selected" data-theme-choice="light-green"><span class="swatch" style="background:#dcebc5"></span><span class="theme-name">Light green</span></button>
      <button class="theme" data-theme-choice="acid-green"><span class="swatch" style="background:#c9ed91"></span><span class="theme-name">Acid green</span></button>
      <button class="theme" data-theme-choice="fire"><span class="swatch" style="background:linear-gradient(135deg,#ffad4d 50%,#d53328 50%)"></span><span class="theme-name">Fire orange &amp; red</span></button>
      <button class="theme" data-theme-choice="black"><span class="swatch" style="background:#17191c"></span><span class="theme-name">Black</span></button>
      <button class="theme" data-theme-choice="white"><span class="swatch" style="background:#fff"></span><span class="theme-name">White</span></button>
      <button class="theme" data-theme-choice="rainbow"><span class="swatch" style="background:linear-gradient(135deg,#ff8fb2,#ffe27a 35%,#7ae2a0 60%,#7ab8ff 85%)"></span><span class="theme-name">Rainbow</span></button>
      <button class="theme" data-theme-choice="ocean"><span class="swatch" style="background:#38bdf8"></span><span class="theme-name">Ocean blue</span></button>
      <button class="theme" data-theme-choice="violet"><span class="swatch" style="background:#3b2a63"></span><span class="theme-name">Violet night</span></button>
      <button class="theme" data-theme-choice="sunset"><span class="swatch" style="background:linear-gradient(135deg,#ffb35c 50%,#f0442e 50%)"></span><span class="theme-name">Sunset</span></button>
      <button class="theme" data-theme-choice="rose"><span class="swatch" style="background:#f472b6"></span><span class="theme-name">Rose</span></button>
    </div>
    <label class="label">Tabs</label>
    <label class="sleep"><input id="sleep" type="checkbox"><span><strong>Sleep tabs when I switch away</strong><small>Off by default: tabs stay awake in the background. Turn this on to pause audio and video in tabs you leave.</small></span></label>
    <div class="actions"><button id="save" class="continue">Save and continue</button><button id="defaults" class="defaults">Use default settings</button></div>
  </main>
  <script>
    let selectedTheme = 'light-green';
    function send(action, value = '') { window.ipc.postMessage(JSON.stringify({ action, value })); }
    document.querySelectorAll('[data-theme-choice]').forEach(button => button.onclick = () => {
      selectedTheme = button.dataset.themeChoice;
      document.documentElement.dataset.theme = selectedTheme;
      document.querySelectorAll('[data-theme-choice]').forEach(item => item.classList.toggle('selected', item === button));
    });
    document.getElementById('save').onclick = () => send('first-run-save', JSON.stringify({ theme: selectedTheme, sleep_inactive_tabs: document.getElementById('sleep').checked }));
    document.getElementById('defaults').onclick = () => send('use-defaults');
  </script>
</body>
</html>"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_plain_words_to_searches() {
        assert_eq!(
            resolve_address("hello world", "duckduckgo"),
            "https://duckduckgo.com/?q=hello+world"
        );
        assert_eq!(
            resolve_address("rust lang", "brave"),
            "https://search.brave.com/search?q=rust+lang"
        );
    }

    #[test]
    fn resolves_web_addresses() {
        assert_eq!(
            resolve_address("example.com", "duckduckgo"),
            "https://example.com"
        );
        assert_eq!(
            resolve_address("https://example.com/page", "duckduckgo"),
            "https://example.com/page"
        );
        assert_eq!(
            resolve_address("acidify.help", "duckduckgo"),
            "acidify.help"
        );
    }

    #[test]
    fn resolves_local_servers_over_http() {
        assert_eq!(
            resolve_address("localhost:8080", "duckduckgo"),
            "http://localhost:8080"
        );
        assert_eq!(
            resolve_address("127.0.0.1:3000", "duckduckgo"),
            "http://127.0.0.1:3000"
        );
    }

    #[test]
    fn suggests_corrections_only_for_nearby_hosts() {
        assert_eq!(
            suggested_url("https://gogle.com").as_deref(),
            Some("https://google.com/")
        );
        assert_eq!(suggested_url("https://wikipedia.org"), None);
        assert_eq!(suggested_url("https://example.com/login"), None);
    }

    #[test]
    fn computes_edit_distance() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("same", "same"), 0);
    }

    #[test]
    fn matches_urls_with_normalization() {
        assert!(same_page_url("https://example.com", "https://example.com/"));
        assert!(!same_page_url("https://example.com", "https://example.org"));
        assert!(!same_page_url("", "https://example.com"));
    }

    #[test]
    fn detects_connection_error_pages() {
        assert!(page_has_connection_error("This site can't be reached"));
        assert!(page_has_connection_error("ERR_NAME_NOT_RESOLVED"));
        assert!(!page_has_connection_error("Welcome to my website"));
    }

    #[test]
    fn escapes_html_special_characters() {
        assert_eq!(
            escape_html("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }

    #[test]
    fn normalizes_new_themes() {
        assert_eq!(normalize_theme("rainbow"), "rainbow");
        assert_eq!(normalize_theme("ocean"), "ocean");
        assert_eq!(normalize_theme("violet"), "violet");
        assert_eq!(normalize_theme("sunset"), "sunset");
        assert_eq!(normalize_theme("rose"), "rose");
        assert!(CHROME_HTML.contains("[data-theme=\"rainbow\"]"));
        assert!(HOME_HTML.contains("[data-theme=\"ocean\"]"));
        assert!(PANEL_HTML.contains("[data-theme=\"violet\"]"));
        assert!(SETUP_HTML.contains("data-theme-choice=\"rainbow\""));
    }

    #[test]
    fn parses_devtools_callback_payloads() {
        let plain = parse_callback_json(r#"{"html":"<p>hi</p>"}"#).unwrap();
        assert_eq!(plain["html"], "<p>hi</p>");
        let encoded = parse_callback_json(r#""{\"ok\":true,\"value\":\"42\"}""#).unwrap();
        assert_eq!(encoded["value"], "42");
        assert_eq!(
            suggested_html_filename("https://example.com/a", "My Page!"),
            "My Page.html"
        );
        assert_eq!(suggested_html_filename("", ""), "acidify-page.html");
    }

    #[test]
    fn normalizes_settings_values() {
        assert_eq!(normalize_theme("fire"), "fire");
        assert_eq!(normalize_theme("purple"), "light-green");
        assert_eq!(normalize_search_provider("brave"), "brave");
        assert_eq!(normalize_search_provider("altavista"), "duckduckgo");
        assert_eq!(normalize_proxy_type("socks5"), "socks5");
        assert_eq!(normalize_proxy_type("ftp"), "http");
    }

    #[test]
    fn derives_display_titles() {
        assert_eq!(
            page_display_title("  Example  ", "https://example.com"),
            "Example"
        );
        assert_eq!(
            page_display_title("   ", "https://example.com"),
            "example.com"
        );
        assert_eq!(page_title_from_url("acidify.help"), "Acidify Help");
    }

    fn rect_box(rect: Rect) -> (f64, f64, f64, f64) {
        let position = rect.position.to_logical::<f64>(1.0);
        let size = rect.size.to_logical::<f64>(1.0);
        (position.x, position.y, size.width, size.height)
    }

    fn overlaps(left: Rect, right: Rect) -> bool {
        let (lx, ly, lw, lh) = rect_box(left);
        let (rx, ry, rw, rh) = rect_box(right);
        lx < rx + rw && rx < lx + lw && ly < ry + rh && ry < ly + lh
    }

    #[test]
    fn page_area_never_overlaps_browser_chrome() {
        // New tab web views are created above older ones in the window, so
        // the page area must never sit on top of a toolbar or panel view.
        for size in [LogicalSize::new(1260.0, 820.0), LogicalSize::new(300.0, 200.0)] {
            let rail = rail_bounds(size);
            let toolbar = toolbar_bounds(size);
            for devtools_open in [false, true] {
                for panel_open in [false, true] {
                    let page = tab_bounds(size, devtools_open, panel_open);
                    assert!(!overlaps(page, rail), "page overlaps the rail at {size:?}");
                    assert!(!overlaps(page, toolbar), "page overlaps the toolbar at {size:?}");
                    if panel_open {
                        assert!(
                            !overlaps(page, panel_bounds(size, devtools_open)),
                            "page overlaps the open panel at {size:?}"
                        );
                    }
                    if devtools_open {
                        assert!(
                            !overlaps(page, devtools_bounds(size)),
                            "page overlaps the DevTools dock at {size:?}"
                        );
                    }
                    assert!(rect_box(page).2 >= 0.0 && rect_box(page).3 >= 0.0);
                }
            }
        }
    }
}
