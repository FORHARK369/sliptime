# SlipTime

[中文](README.md) · **English**

A lightweight Windows and macOS countdown timer, pomodoro / focus timer and sleep reminder, with a floating mini clock that stays always on top and can be click-through. A single native Rust app: the default build needs no GPU and takes a few MB of memory while it sits in the tray. Same family as desktop countdown widgets, pomodoro apps and floating clocks, just lighter and quieter.

[Download](../../releases/latest) · Windows 10/11 x64 · macOS 11+ (universal: Apple silicon and Intel) · English / 中文

Two Windows builds: **SlipTime.exe** (CPU-drawn, smallest memory) and **SlipTime-GPU.exe** (GPU-drawn, smoother animation, more memory). On macOS get **SlipTime-macOS.zip**, unzip and drag SlipTime into Applications. The app is not signed: the first time, right-click SlipTime → Open, or run `xattr -dr com.apple.quarantine /Applications/SlipTime.app` in Terminal.

The macOS build is a native adaptation: system vibrancy and rounded corners, a menu bar item instead of the tray (click for the menu), reminders as system notifications, the mini clock floats over every Space and full-screen app, ⌘W closes the window without quitting and ⌘Q quits, clicking the Dock icon brings a hidden window back, start at login via a LaunchAgent, data in ~/Library/Application Support/SlipTime.

**Fluent**
![Fluent style](docs/preview-standard.png)

**Glass**
![Glass style](docs/preview-glass.png)

## What it does

- **Countdown**: wheel picker or just type; presets 1 / 25 / 45 min and 2 h; ends with three soft chimes and a small toast that never steals focus
- **Focus cycles**: focus N min → break M min → repeat, any number of rounds (or endless), switching on its own; click the focus bar to start, the gear beside it to set focus / break / rounds; picking a rhythm (25+5 …) runs endless rounds unless you have set the rounds yourself
- **Sleep reminder**: set bedtime (or wake-up time) and how long to sleep, with the resulting wake-up (or bed) time shown large; see how long until bed, or how much sleep is still possible once it's late; remind on time or 10 / 30 min early
- **Mini clock**: always on top, opacity down to 5% (the digits get a faint embossed edge so they stay legible), click-through; a very light shadow of its own, which can be switched off in Settings; when a countdown ends, two little glass droplets (again / focus, Windows) bud off the clock's edge (flipping sides near the screen edge) and shrink back after 10 s; with no window shown they appear by the bottom-right corner
- **Break nudge**: outside timers, every 45 min of continuous computer use the mini clock "breathes" once (1.5 s, silent); 5 min away resets it; can be switched off in Settings
- **Looks**: Fluent (Mica, default) or Glass (liquid glass with no painted-on highlights: the only light follows the pointer, controls give and spring back when pressed); dark text, light text or follow the system, for use over any background; the full window has its own opacity
- **Light**: CPU-drawn UI with GDI output that redraws only what changed and sits at zero CPU when idle; no audio library; gives memory back when hidden in the tray

## Hidden tricks

| Do | Get |
| --- | --- |
| Type digits, press Enter | That many minutes, started (90 = 1:30:00) |
| Flick the wheel fast | Bigger strides; click a number above/below to jump to it |
| Scroll over the mini clock | Opacity |
| Click / double-click the mini clock | Pause–resume / full window |
| Window edges and corners | Drag to resize; shrink the full window far enough and it becomes the mini clock, stretch the mini clock far enough and it becomes the full window (in place; the places each mode remembers for the buttons stay) |
| Scroll over blank parts of the sleep page | Switch between Bedtime and Wake-up |
| Click the taskbar button | Minimizes the window when it is in front, otherwise brings it back |
| Wheel over a quick-start cell in the menu | ±5 min for this start (settings stay as they are) |
| Double-click the tray icon | Show the window |
| Move to another screen | Resized for the new screen (keeps its share of the screen when the sizes differ a lot), always fully on screen |
| Click-through on: the faint band at the edge | Left-drag = resize, right-click = menu |
| Click-through on: hover the clock | It fades away to show what's underneath |
| Empty space in the full window | Drag to move |
| Space / Esc / Ctrl+Tab | Start–pause / reset / switch page |
| ⌘W / ⌘Q (macOS) | Close the window (stays in the menu bar) / quit |

Click the tray icon (macOS: the menu bar item) for the menu, with a quick row at the bottom: Timer | Break (15 min) | Focus; double-click the tray icon to show the window. Right-clicking the window opens the menu too, and on the mini clock the quick row sits at the top. Set-once options (start at login, style, text color, language, shadow, pause click-through when done, check for updates) live under Settings. With the last one on, a finished timer in click-through mode becomes clickable again until you click once or 10 s pass (the droplets are always clickable).
