# Acidify DLL plugins

Drop plugin `.dll` files in this folder (next to the Acidify executable), or
in `%APPDATA%\AcidifyBrowser\dlls`. Acidify registers both folders for native
DLL lookup at startup and loads every `*.dll` in them.

> **Only load DLLs you trust.** A loaded DLL runs with the same privileges as
> Acidify itself — never put a DLL here that you would not run as a program.

## Using plugins

Open **DevTools** (`F12` or `Ctrl+Shift+I`) → **Plugins (DLLs)**:

- See every DLL found, whether it loaded, and its name/version/description.
- Click **Rescan folders** after adding or removing files.
- Select a plugin, type a JSON command, and press **Send command** to call
  its `acidify_plugin_command` export and read the reply.

A working example ships in this folder as `acidify_sample_plugin.dll`
(source in `../plugins/sample-plugin`). Send it `{"command":"ping"}` and it
replies with `pong`.

## Plugin ABI

A plugin DLL (x86_64, `extern "system"` calling convention) may export:

```c
// Static JSON, NUL-terminated. Must stay valid while the DLL is loaded.
const char* acidify_plugin_info(void);
//   -> {"name":"My plugin","version":"1.0","description":"What it does"}

// Takes a NUL-terminated JSON command; returns a NUL-terminated JSON reply
// valid until the next call (or unload the DLL).
const char* acidify_plugin_command(const char* json);
```

Both exports are optional: a DLL with only `acidify_plugin_info` is listed
with its details, and a DLL with only `acidify_plugin_command` can still be
sent commands. DLLs that export neither are still listed (as loaded, with no
info) so you can confirm they were picked up.

## Building the sample plugin

```powershell
cd plugins\sample-plugin
cargo build --release
copy target\release\acidify_sample_plugin.dll ..\..\dlls\
```

## Building a plugin in C

Compile the same two exports as a 64-bit DLL, for example with MSVC:

```c
#include <windows.h>

__declspec(dllexport) const char* acidify_plugin_info(void) {
    return "{\"name\":\"C plugin\",\"version\":\"1.0\",\"description\":\"Made in C\"}";
}

__declspec(dllexport) const char* acidify_plugin_command(const char* json) {
    return "{\"ok\":true,\"result\":\"pong\"}";
}
```

```powershell
cl /LD /O2 myplugin.c
```
