## Features

1. **Taskbar Transparency & Instant Full Hide**
   - **Full Hide + Custom Global Hotkey**: Record any custom hotkey in Settings (default `Alt + T`, with an enable/disable toggle and automatic low-level keyboard hook fallback if the hotkey is occupied) to instantly toggle between completely hidden and visible taskbar modes. When hidden, `ABS_AUTOHIDE` frees the full screen work area while keeping Windows 11's notification tray accessible behind the scenes.
   - **Native Taskbar Transparency**: Applies native Win32 transparency (`SetWindowCompositionAttribute`) when the taskbar is visible.
   - **Crash-Safe Recovery**: Writes a recovery journal (`%LOCALAPPDATA%\eniu\taskbar_recovery.json`) before modifying taskbar state and automatically restores the original taskbar on exit or after an unexpected crash.

2. **macOS-Style Dock**
   - **Customizable Appearance**: Icon size (`50%–140%`), icon spacing (`4–24 px`), screen edge (`Bottom / Top / Left / Right`), alignment (`Center / Left / Right`), bottom/edge offset (`0–160 px`), and glass materials (`Frosted / Acrylic / Transparent`).
   - **Spring Animations**: Damped-spring hover magnification and drag-to-reorder animations that automatically stop rendering when idle (`0%` idle CPU).
   - **Split Left/Right Layout & Strict Deduplication**:
     - **Left (Pinned)**: Custom pinned shortcuts with drag-and-drop pinning, internal drag reordering, and drag-out or right-click unpinning. Running pinned apps display a subtle white indicator dot below their left-side icon without duplicating them on the right.
     - **Right (Running Overview)**: Displays active and user-installed background apps with customizable app hiding, automatic `.lnk` target / install-subfolder matching, and strict deduplication against pinned items. Clicking any running or background tray app activates it natively via Windows UI Automation (preserving window size, position, maximized/fullscreen state, minimize, and close-to-tray behavior — even while the Windows taskbar is hidden). Right-click **Close App (Exit Background)** cleanly terminates the app and its background processes.
   - **Matching Glass Context Menu**: Renders above the Dock with matching glass material.
   - **Quick Summon Hotkey**: Configurable hotkey (with toggle) to bring the Dock to the front from any fullscreen or maximized application.

3. **Dynamic Island Clock & Message Center**
   - **Always-On Compact Clock Pill**: Displays a sleek, compact `HH:mm` clock capsule at the top-center of the primary display when idle (redraws only when the minute changes).
   - **Real-Time App Message Alerts**: Captures incoming messages via Windows `SHELLHOOK` (`HSHELL_FLASH`) and background window unread-title changes, smoothly expanding with spring physics.
   - **App-Grouped Tabs & Persistent Alerts**: Hover or click to expand into per-app tabs (`All` + individual app tabs with icons and unread counts). Messages never auto-dismiss — they are cleared only when you click a message (opening the app using the same native activation pipeline as the Dock) or switch focus to that app.

4. **Standalone File Grid**
   - Click the File Grid icon on the right end of the Dock to open a frosted-glass file shelf.
   - **Physical Managed Storage**: Defaults to `<install_dir>\file_grid` (customizable in Settings). Dragging files or folders in copies them safely by default (hold `Shift` or switch to Move mode in Settings to move), with nested folder browsing, folder creation, Reveal in Explorer, and Move to Recycle Bin.
   - **Independent Icon Scaling**: Supports `50%–140%` icon scaling via Settings, `- / +` buttons, or `Ctrl + Mouse Wheel`.

5. **Multi-Monitor Desktop Wallpapers**
   - **Local Wallpaper Library**: Filter by `All / Video / Image` and import local images or videos via the `+` card or drag-and-drop.
   - **Detail Preview & Per-Screen Application**: Click any item to preview with a floating glass bar to apply to individual monitors (`Screen 1`, `Screen 2`, …), cancel per screen (restoring the original system wallpaper), or remove from the library.
   - **Native Zero-Dependency Engine**: Uses `IDesktopWallpaper` for per-monitor static images and hardware-accelerated Media Foundation (`MFPlay`) with automatic full-screen cover cropping (`object-fit: cover`) and occlusion auto-pause for dynamic video wallpapers.

6. **System Settings**
   - Includes a **Launch at Startup** toggle backed by `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (no admin rights required, automatically synced on startup and cleaned up on MSI uninstall).

## Building from Source

### Prerequisites
- Windows 10 / 11 (x64)
- Rust toolchain (`rustc` / `cargo`, MSVC target `x86_64-pc-windows-msvc`)

### Build & Run
```powershell
cargo test -- --test-threads=1
cargo build --release
.\target\release\eniu.exe
```

Once launched, `eniu` stays in the system tray — double-click the tray icon or right-click an empty area of the Dock to open Settings.

### Building the MSI Installer (Optional)
An x64 WiX Toolset v3 installer definition is provided in `installer/eniu.wxs`:

```powershell
candle.exe -arch x64 -ext WixUIExtension -ext WixUtilExtension installer\eniu.wxs
light.exe -ext WixUIExtension -ext WixUtilExtension -cultures:zh-CN -spdb -out dist\eniu-1.0.0-x64.msi eniu.wixobj
```

The installer lets you choose the installation directory, creates Start Menu and Desktop shortcuts, pre-creates `<install_dir>\file_grid` with user write permissions, and cleans up startup registry entries upon uninstallation.
