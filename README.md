# Project Switch (Rust)

Fast CLI tool to manage and switch between clients. Written in Rust for blazing fast performance (~1-5ms startup time).

## Build

```bash
./build.sh      # macOS / Linux
./build.ps1     # Windows (PowerShell)
```

The Docker build writes to `bin/.staging`. Only after it succeeds are running `project-switch`/`project-switch-hotkey` processes stopped, the staged binaries moved into `bin/<target>`, and the hotkey restarted. A failed build leaves running processes and existing binaries untouched.

On macOS, `build.sh` signs the staged binaries with the certificate set in `SIGN_IDENTITY`, with a fixed identifier and team, so the hotkey keeps its Accessibility permission across rebuilds and certificate renewals. If signing fails, the build fails. After renewing the certificate, update `SIGN_IDENTITY` to its new SHA-1.

Outputs:
- `bin/windows/project-switch.exe`, `project-switch-hotkey.exe`, `WebView2Loader.dll`
- `bin/macos/project-switch`, `project-switch-hotkey`, `start-hotkey.sh`
- `bin/linux/project-switch`

## Install

**Windows:**
```powershell
copy bin\windows\project-switch.exe C:\path\to\your\PATH\
```

**Linux/macOS:**
```bash
sudo cp bin/linux/project-switch /usr/local/bin/
```

### Hotkey auto-start

**Windows:** tick **Start at login** in the `project-switch-hotkey` tray menu. It registers a per-user At-log-on scheduled task (`project-switch-hotkey`) that launches `%LOCALAPPDATA%\project-switch\project-switch-hotkey.exe` at session start, ahead of the `Run` key apps and Explorer's Startup folder, and deletes any old `project-switch` shortcut in `shell:startup`. If Windows refuses to create the task, an `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` entry is registered instead. Untick it to remove both. The tick shows what is actually registered.

**macOS:** run `bin/macos/start-hotkey.sh`.

## Usage

```bash
# Switch between clients
project-switch switch

# Show current client
project-switch current

# List openable items for the current client (interactive)
project-switch list

# Manage the Paprika grocery list (see "Paprika grocery list" below)
project-switch grocery list

# Log in to Google Calendar for the launcher's alt+c sidebar (see "Calendar sidebar" below)
project-switch calendar auth work
```

### Tab completion

In the launcher (terminal `list`, `list --gui` and the hotkey launcher), Tab completes the highlighted item's key. In the GUI it fills the full key plus a space, ready for arguments: type `fire`, press Tab, type `integrator`, press Enter to run `firefox-create-profile integrator`. Keys that contain spaces (e.g. a `Visual Studio Code` shortcut) are filled without the trailing space.

### Built-in switch item

The launcher list (terminal `list`, `list --gui` and the hotkey launcher) always contains a `switch` item — no config needed. Its detail column shows the active selection (e.g. `apm / web`), matching `project-switch current`. It ranks by recency like any other item. In the GUI, Enter opens the in-window client/project picker; in the terminal it runs the interactive `switch` prompt.

Delete any legacy config command that re-invokes the binary (e.g. `key: switch` with `command: project-switch.exe switch`). It is no longer intercepted: it spawns a nested process that does nothing useful from the GUI, and it duplicates the built-in row.

### Built-in synergy item

On Windows with [Synergy 3](https://symless.com/synergy) installed, the launcher list (terminal `list`, `list --gui` and the hotkey launcher) contains a `synergy` item, with no config needed. It shows whether Synergy is sharing the mouse and keyboard, and Enter pauses or resumes it:

- `synergy  -  sharing, Enter to pause`
- `synergy  -  paused, Enter to resume`

How it behaves:

- "Sharing" means Synergy is switched on (a `synergy-core.exe` process exists), not that another computer is connected.
- The status is checked once, each time the launcher opens. The GUI checks in the background and shows `checking` until it's known; Enter does nothing until then.
- Enter always does what the row says, even if Synergy's state has changed since the launcher opened.
- In the GUI the request runs after the launcher closes. If Synergy's per-user service (`synergy-service.exe`) isn't running, it is started first, which can restart sharing for a few seconds before a pause takes effect. If Synergy doesn't start, or hasn't paused or resumed within 15 seconds, the launcher reopens with the reason in its error banner.
- Requests go to Synergy's own undocumented local API (`127.0.0.1:24803`, found in Synergy 3.9.1), so a Synergy update could break this item.
- A config command with the key `synergy` replaces the built-in item. The `Synergy` app shortcut is still listed separately as `[app] Synergy`.

## Configuration

Uses `~/.project-switch.yml` for configuration. See `example-config.yml` for reference.

### Shortcuts

With `shortcuts.enabled`, `project-switch list` also indexes installed apps:

- **Windows** (`.lnk`/`.url`): user and public Desktop (flat), user and all-users Start Menu (recursive), plus packaged apps via `shell:AppsFolder`.
- **macOS** (`.app`): `/Applications` and `~/Applications` (flat), `/System/Applications` (recursive, so `Utilities/` apps like Activity Monitor and Terminal are found; never descends into `.app` internals).
- **Linux:** none.

`shortcuts.extraPaths` are scanned recursively. `shortcuts.exclude` patterns match the display name case-insensitively, as exact, `prefix*`, `*suffix` or `*contains*`:

```yaml
shortcuts:
  exclude:
    - "Migration Assistant"
    - "*Utility"
```

### Config Sharing

To share client definitions across machines, use the `include` field to reference a shared config file (e.g. stored in a dotfiles repo):

**Shared file** (`~/dotfiles/project-switch.yml`):
```yaml
clients:
  - name: myapp
    description: My main application
    commands:
      - key: docs
        url: https://docs.myapp.com
      - key: github
        url: https://github.com/user/myapp
      - key: build
        command: cargo build --release  # Runs as terminal command, not in browser
global:
  - key: search
    url: https://google.com/search?q=
```

**Local file** (`~/.project-switch.yml`):
```yaml
include: ~/dotfiles/project-switch.yml

currentClient: myapp
defaultBrowser: chrome
shortcuts:
  enabled: true
clients:
  - name: myapp
    path: C:\Users\me\projects\myapp
    browser: chrome
```

**Merge rules:**
- **Scalars** (`currentClient`, `currentProject`, `defaultBrowser`, `designBrowser`): local wins if present, otherwise base
- **`clients`**: matched by `name`, then merged field-by-field (local fields win)
- **`projects`** (nested under a client): matched by `name`, merged field-by-field; a project cannot itself contain a `projects` field
- **`commands`** (project-level, client-level, and `global`): matched by `key`, then merged field-by-field
- **`shortcuts`**: local replaces entirely (machine-specific)
- **`paprika`**: merged field-by-field (local `image` / `token` / `email` / `password` win)
- Missing include file: warning printed, continues with local config only
- Only one level of include is supported (nested includes are ignored)
- The tool never writes to the included file

**Nested projects:**
Each client may contain a `projects:` array. When a project is selected, the effective command set is `project > client > global` (project commands override client commands; both override global). `project-switch switch` presents clients first; if the selected client has nested projects, a second prompt lets you pick the client itself (`<name> (client)`) or one of its projects.

**Schema migration:** Old configs using `projects:` / `currentProject:` are rewritten in place to `clients:` / `currentClient:` on first load. Included configs are migrated too.

See `example-include-config.yml` for a full shared config example.

## Browser choice

A URL opens in the first `browser` set on the command, project or client, then in `defaultBrowser`. If none is set, it opens in the system default browser.

The value `default` also means the system default browser, and can be used for `defaultBrowser`, `designBrowser` or any `browser`. A command's `args` are ignored when its URL opens in the system default browser, because they can't be passed on to it.

Links clicked inside the webview window don't use `browser` or `defaultBrowser`. See [Links in the webview](#links-in-the-webview) for those, including `designBrowser`.

A command's `browser` can be a list of `{label, value}` entries instead of a single string, to open the same URL under different identities (e.g. one Firefox profile each):

```yaml
global:
  - key: member-dev
    url: https://member.dev.example/
    browser:
      - label: integrator
        value: firefox -P integrator
      - label: integrator+coach
        value: firefox -P coach
```

- With two or more entries, selecting the command in terminal `list` prompts with the labels; the chosen entry's `value` is launched exactly as a string `browser` would be, with the command's `args` and any typed URL args applied.
- A one-entry list opens immediately, like a string.
- The GUI launcher (hotkey / `list --gui`) shows the labels in the window; Enter opens with the chosen entry and Esc returns to the item list. The hidden `open` command uses the first entry.
- The last label picked for each command is remembered in `~/.project-switch-browser-choices.yml` and listed first next time; a remembered label no longer in the list is ignored.
- Only command-level `browser` takes a list. A list on a client, project, `defaultBrowser` or `designBrowser`, an empty list, or duplicate labels in one list fail config load.
- In an `include` merge, a local `browser` (string or list) replaces the base one entirely.

## Webview

A command with `webview: true` opens its `url` in a single reusable webview window (Windows and macOS) instead of a browser. Only one webview window exists: if it is already open, selecting any webview command just brings it to the front and leaves its page alone.

Add `navigate: true` to have the command also send its URL to an already-open window. A URL with the same origin as the current page is applied client-side (`history.pushState` plus a `popstate` event) so a single-page app reacts without reloading; any other URL is loaded normally. `navigate` requires `webview: true`.

```yaml
global:
  - key: assist
    url: http://localhost:3100
    webview: true            # only brings an open window to the front
  - key: assist - new
    url: http://localhost:3100/?new
    webview: true
    navigate: true           # also routes an open window to /?new
```

Add `maximized: true` to have the command open the window maximised when it starts a new one, on the monitor its saved or default rect sits on. It has no effect when the window is already open. While the window is maximised its placement is not saved to `~/.project-switch-webview.yml`, so restoring it returns to the last un-maximised rect. The temporary places assist moves the window to are not saved either, on Windows or macOS. On Windows only, a minimised window's placement is also not saved. `maximized` requires `webview: true`.

```yaml
global:
  - key: assist
    url: http://localhost:3100
    webview: true
    maximized: true          # a fresh window opens maximised
```

### Links in the webview

A link to another site opens in the system default browser, whatever `browser` and `defaultBrowser` say. Set the top-level `designBrowser` to choose a different browser for design links, such as the one behind assist's **Open design** button:

```yaml
designBrowser: firefox -P work
```

- It takes the same string as `defaultBrowser`: a browser name or path with optional arguments, or `default` for the system default browser. When it is unset, design links open in the system default browser; it does not fall back to `defaultBrowser`.
- A design link is any claude.ai artifact address, wherever it is clicked: `https://claude.ai/artifact/<id>` or `https://claude.ai/code/artifact/<id>`. Other links, including other claude.ai pages, stay on the system default browser.
- In an `include` merge, a local `designBrowser` wins over the included one, so set it in the local file to make it per machine. Update project-switch on every machine before adding it to a shared file: older versions reject config keys they don't know.
- A changed value applies to the next click, without reopening the webview.
- If the config can't be read or the browser fails to launch, the link opens in the system default browser and the reason is written to `~/.project-switch.log`.

## Keyboard shortcuts

Add `hotkey` to a command to run it with one keystroke in the GUI launcher (hotkey / `list --gui`):

```yaml
global:
  - key: assist
    url: http://localhost:3100
    webview: true
    hotkey: alt+a
  - key: assist - new
    url: http://localhost:3100/?new
    webview: true
    navigate: true
    hotkey: alt+n
  - key: next
    command: ...
    hotkey: alt+x
```

- Format: one or more of `alt`/`ctrl`/`shift` plus a single letter or digit, joined by `+`, case-insensitive (`alt+a`, `ctrl+shift+1`). A key with no modifier is invalid.
- Pressing the combo in the main item list runs the command exactly as if it were selected and Enter pressed, whatever is typed; the letter is not inserted into the input. A multi-entry `browser` list still opens the browser picker.
- Hotkeys are ignored while the switch picker or browser picker is open, and in calculator (`=`) or file path input.
- Only commands in the active effective set (project > client > global) are bound. When levels share a combo, the more specific level wins.
- An invalid `hotkey`, or two commands in the same command list sharing a combo, fails config load. In an `include` merge, `hotkey` merges by command key like other command fields.
- Not supported in terminal `list`.

## Paprika grocery list

`project-switch grocery` manages a [Paprika](https://www.paprikaapp.com/) grocery list by running the [`ghcr.io/staff0rd/paprika`](https://github.com/staff0rd/paprika) Docker image, so Docker must be installed and running. It's opt-in via a `paprika:` section in `~/.project-switch.yml`:

```yaml
paprika:
  image: ghcr.io/staff0rd/paprika   # optional; this is the default
  token: ...                        # written by `project-switch grocery auth`
  email: me@example.com             # optional; add by hand to log in again automatically
  password: ...                     # optional; stored in plain text
```

A bare `paprika:` is enough to enable it before you've logged in.

With `email` and `password` set, commands never stop at a login prompt: the container runs with `-i` and project-switch pipes the credentials to its email/password prompts, so a missing or rejected token is replaced by a fresh login and the new token is saved as `paprika.token`. This works from the GUI launcher too. The password is stored **in plain text** in `~/.project-switch.yml` (or the included file you put it in), so only add it if you're comfortable with that. If Paprika rejects the configured credentials, the error names `paprika.email`/`paprika.password` so you know to fix them. Like `image` and `token`, local `email`/`password` win over an included file's.

```bash
# Log in (prompts for your Paprika email and password inside the container)
project-switch grocery auth

# Show unpurchased items on every grocery list, grouped by aisle
project-switch grocery list

# Add to / remove from the default list, or a named one (case-insensitive)
project-switch grocery add "Milk"
project-switch grocery remove "Nails" --list "Hardware"

# Remove entries by uid, on any list
project-switch grocery remove --uid 1A2B 3C4D
```

- `auth` runs the container with `-it` and saves the token as `paprika.token` in `~/.project-switch.yml`, never in an included file. Run it from a terminal (or configure `email`/`password` and it logs in without prompting).
- Every other command writes the token into a fresh temp dir, bind-mounts it into the container as `~/.paprika` and deletes the dir afterwards. On macOS/Linux the container runs as your uid with `HOME=/tmp/paprika`, because the image's own home is private to its `paprika` user. No Docker volume is created.
- Without `email`/`password`, a missing token, or one Paprika rejects, fails with a prompt to run `project-switch grocery auth`.
- Other container errors (Docker not running, an unknown list or item) are printed as-is.
- Entries in the same aisle for the same ingredient and description are merged into one row (in `list` and both pickers): quantities with matching units are summed, including fractions like `½` (`20 g` + `20 g` → `40 g`), and the rest are joined with ` + ` (`zest + zest and juice of 1 lemon`). Removing a merged row from a picker removes every entry behind it.

With `paprika:` configured, the launcher (`project-switch list` and the GUI) gets a built-in `grocery` item. `grocery milk` adds Milk to the default list; in the GUI it runs in the background and failures show in the error banner. In `project-switch list`, Enter on `grocery` alone shows the default list's items, each prefixed with its aisle in Paprika's aisle order, and removes the one you pick.

In the GUI, Enter on `grocery` alone opens an in-window picker of the default list (it shows a loading state while the container runs):

- Items sit under grey aisle headings in Paprika's aisle order, with items that have no aisle last under Other. Headings can't be selected; Up/Down move between items.
- Type to filter the items (headings with no matching item are hidden); Enter removes the highlighted one.
- If the filter matches nothing, the picker offers `+ Add "<filter>"`; Enter adds it.
- The list refreshes after each change. Esc returns to the item list.
- Errors, including a missing or rejected token, show in the error banner.

Only the default list is available in the launcher; use `project-switch grocery ... --list <name>` for others.

## Calendar sidebar

Press `alt+c` in the GUI launcher (hotkey / `list --gui`) to widen the window from 700 to 1000 px and show today's Google Calendar events in a sidebar to the right of the item list. It reads the Google Calendar API directly with a read-only OAuth login, merging one or more Google accounts.

### Create the OAuth client

1. In the [Google Cloud console](https://console.cloud.google.com/projectcreate), create (or pick) a project.
2. Enable the [Google Calendar API](https://console.cloud.google.com/apis/library/calendar-json.googleapis.com) for it.
3. Configure the [OAuth consent screen](https://console.cloud.google.com/auth/overview). For a Workspace account, an **Internal** audience needs no verification. For personal Gmail accounts, choose **External** and add each Gmail address as a [test user](https://console.cloud.google.com/auth/audience).
4. [Create an OAuth client ID](https://console.cloud.google.com/auth/clients/create) of type **Desktop app**, and copy its client ID and secret.

One client serves every account; only the refresh tokens are per account.

### Configure and log in

```yaml
calendar:
  clientId: 1234-abc.apps.googleusercontent.com
  clientSecret: GOCSPX-...
  accounts:
    - label: work
      refreshToken: ...   # written by `project-switch calendar auth work`
    - label: personal
      refreshToken: ...
```

```bash
# Log in to a Google account and save its refresh token under the label "work"
project-switch calendar auth work
```

- `calendar auth <label>` opens a Google login in your browser (scope `calendar.readonly`), receives the result on a local `127.0.0.1` port, and saves the refresh token as that account's `refreshToken` in the local `~/.project-switch.yml`, never in an included file. The account is added if the label isn't listed yet. If the browser doesn't open, the login URL is printed.
- The client ID and secret can live in an included file; in an `include` merge, `accounts` merge by `label` and local values win.
- Tokens and the client secret are never logged.

### Sidebar behaviour

- `alt+c` again, or Esc, closes the sidebar and restores the 700 px window; a second Esc hides the launcher as usual. The input, filtering, arrow keys, Enter and command hotkeys keep working while it's open. `alt+c` is reserved: a command with `hotkey: alt+c` fails config load.
- Each account shows every calendar ticked (`selected`) in its Google calendar list. Recurring events are expanded by Google, and times show in local time. Cancelled events, working-location entries and events you've declined are hidden. A meeting that appears in two accounts with the same title and times shows once.
- The header shows the date and the data's age (`updated 2 min ago`). Events are fetched in the background when the sidebar opens and cached for 5 minutes in `~/.project-switch-calendar.yml` (events only, never tokens or the client secret), so each new launcher pop reuses them; after that, reopening keeps the old events visible with `refreshing` in the header until the refetch completes.
- All-day events are pinned above the grid. The hour grid covers 08:00–18:00 and grows, with a scrollbar, when an event falls outside that range. Blocks are sized by duration, overlapping events sit side by side, finished events are dimmed, and a red line marks the current time. Hover a block for its full title and times; click it to open the event in Google Calendar in your `defaultBrowser` and hide the launcher. The link carries `authuser` set to the account the event came from, so events from a non-default Google account open in that account rather than showing *event not found*. Events loaded from a cache written by an older version aren't clickable until the next refresh.
- Blocks use the event's own Google colour, falling back to its calendar's colour, mapped to Google Calendar's current web palette.
- A failing account shows `Calendar '<label>': ...` in the error banner while the other accounts still render. A missing or revoked token says to run `project-switch calendar auth <label>`.
- With no `calendar` section, or no account with a token, the sidebar shows `No calendars configured` with setup instructions.

## Webserver

The `project-switch-hotkey` tray app can manage background webservers (the assist UI). Configure them as a `webservers` list in `~/.project-switch.yml`; each gets its own tray submenu (Enabled, Restart, Open in browser, View logs):

```yaml
webservers:
  - name: pc-wsl
    enabled: true
    target: wsl                 # runs inside WSL (Windows only)
    distro: Ubuntu              # optional; uses the default WSL distro if omitted
    command: assist --no-open   # default
    port: 3100                  # default; drives "Open in browser" and the running check / stop
  - name: pc-windows
    enabled: true
    target: native              # runs on the host itself
    command: assist sessions web --no-open --port 3101
    port: 3101
```

`target` defaults to `wsl` on Windows and `native` elsewhere. A `wsl` server runs via a WSL login shell (`bash -lc`); a `native` server runs through `pwsh` on Windows and your login shell (`$SHELL -ilc`) on macOS.

Each server is checked and stopped by the port it listens on, so every server needs its own `port`. The `command` binds the port, so to move it you must set both: point the command at the port and match `port`. The bare `assist --no-open` is fixed to 3100 — use the subcommand form to choose a port. Separate ports also let two Windows accounts each run their own webserver without colliding on the shared host port (relevant under WSL mirrored networking, where a port bound in one account's WSL is visible machine-wide).

Each server logs to `assist-<name>.log` in `%LOCALAPPDATA%\project-switch` (Windows) or `~/Library/Logs/project-switch` (macOS).

The older single `webserver` key (same fields minus `name`, logging to `assist.log`) is still read when `webservers` is absent.

Because a login shell sources your `.profile`, any blocking setup there (for example an ssh-agent / SSL-key unlock step) can hang or fail at boot and take the webserver down.

When launching the webserver, the tray sets `PROJECT_SWITCH_WEBSERVER=1` in the shell's environment before the profile is sourced. Guard only the passphrase prompt, not the whole ssh-agent setup — the webserver must still attach to your persistent agent so git can reach the key once it is unlocked. With [keychain](https://www.funtoo.org/Keychain), use `--noask` for the webserver:

```sh
if [ -z "$PROJECT_SWITCH_WEBSERVER" ]; then
    eval `keychain --eval <your-key>`
else
    eval `keychain --eval --noask <your-key>`
fi
```

Keychain keeps one persistent agent per host, so unlocking the key once in any interactive shell also unlocks it for the running webserver.
