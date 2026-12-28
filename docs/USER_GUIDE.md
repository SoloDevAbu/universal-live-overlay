# User guide

Universal Live Overlay turns a window or a part of your screen into a small live picture that
floats above your other windows. Everything happens on your computer. Nothing is recorded, saved or
sent anywhere.

## Install

**Windows** 10 (22H2) or 11, 64-bit. Open the installer and follow it. It needs no administrator
rights. If Windows shows "Windows protected your PC", choose **More info**, then **Run anyway**.

**macOS** 14 or later on Apple Silicon (beta). Open the disk image, drag the app to
**Applications** and start it there. If macOS does not open it, go to **System Settings, Privacy &
Security** and choose **Open Anyway**. The app then asks for **Screen & System Audio Recording**:
macOS calls it that, and without it no app can see other windows. The app records neither the
screen nor sound.

## Your first overlay

1. Choose **New capture**.
2. Choose **Window**, **Screen region** or **Monitor**, and pick what to show. A live preview
   appears. For a region, drag on the preview over the part you want. For a window or a monitor,
   tick **Capture only part of it** first.
3. Create the overlay. It floats above your other windows.

Drag an overlay to move it, and drag an edge or a corner to resize it. It lines up with screen edges
and other overlays (Pro); hold **Alt** (**Option** on a Mac) to place it freely. Rest the mouse on it
for its buttons: freeze, let the mouse through, close. Everything else is on the **Overlays** screen.

## Shortcuts

They work in every app. On a Mac, Ctrl is Control, Alt is Option and Backspace is Delete.

| Keys | What it does |
|---|---|
| **Ctrl+Alt+Shift+Backspace** | **Emergency: hides every overlay and turns click-through off** |
| Ctrl+Alt+Shift+H | Hides or shows all overlays |
| Ctrl+Alt+Shift+N | New capture |
| Ctrl+Alt+Shift+T | Click-through for the overlay under the mouse |
| Ctrl+Alt+Shift+F | Freezes the overlay under the mouse |

You can change them under **Keyboard shortcuts** (Pro; the emergency shortcut always).

## The app keeps running

Closing the window leaves the app in the tray (the menu bar on a Mac), so your overlays stay. Click
the icon for the most important commands, or **Quit** to end the app. In the settings you can choose
that closing the window ends it.

## Free and Pro

The free version has one overlay at a time, of a window or a region, with opacity, click-through,
freeze and the standard shortcuts. Pro has as many overlays as your computer can handle, whole
monitors, interactive mode, saved layouts, rounded corners, borders and shadows, magnification,
snapping, your own shortcuts and more performance settings.

Enter your license key under **License**. It is checked on your computer, without the internet. One
purchase is for 2 of your devices.

## When something is not right

- **An overlay is black.** The source may be protected, as films often are. No app can show it.
- **An overlay stands still.** A minimized window sends no picture. Put it behind other windows
  instead.
- **"Source lost".** The window was closed or the monitor unplugged. The overlay comes back by
  itself when it is clear which window it was; otherwise choose **Reconnect**.
- **A yellow frame around a window or screen.** Windows draws it around what is being captured. On
  Windows 10 no app can switch it off. On Windows 11 allow desktop apps to do so in the Windows
  settings: **Privacy & security, Screenshot borders**, then start the app again. The frame also
  stays while another app records the same thing.
- **An overlay is in the way and you cannot click it.** Press the emergency shortcut, or choose
  **Emergency recovery** in the tray menu.
- **A shortcut does nothing.** Another program may use it. **Keyboard shortcuts** says so.
- **A click in interactive mode does nothing.** Some apps accept clicks only while they are in
  front. Click in the app itself.
- **Ask for help** with the log file: **Settings, Help, Log file**. It holds no window titles and
  nothing from your screen.

## Privacy

The app has no account, no telemetry and no server. It goes online only to look for updates, which
you can switch off under **Settings, Updates**. A layout stores which windows it had and where, never
what was in them.

Overlays marked **Sensitive** disappear while **Privacy mode** is on. On Windows they are also left
out of screen sharing and recordings where the other app respects that; from macOS 15 on that is not
possible.

## Remove the app

**Windows:** Settings, Apps, Installed apps, Universal Live Overlay, Uninstall. Tick **Delete the
application data** to remove your settings, layouts and license as well.

**macOS:** quit the app and move it from Applications to the Trash.
