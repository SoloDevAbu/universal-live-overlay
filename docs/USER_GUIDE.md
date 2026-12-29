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

## AI agents (Pro)

An AI agent on your computer, such as Claude Code, can set up overlays for you: "put the build output
in the bottom right corner, half transparent".

1. Open **AI agents** and switch on **Let AI agents control the app**.
2. Choose **Add an agent**, give it a name, and follow the steps shown. For Claude Code that is one
   command to paste into a terminal. The command holds the agent's key, so do not share it.
   If you added one before, run `claude mcp remove --scope user universal-live-overlay` first.
3. Start the agent again and ask it.

The agent can create overlays, move them and change their look at once. The app asks **you** first
when it wants to let clicks through an overlay, close, rename or replace overlays you opened, show
something you marked as sensitive, cover most of a screen, replace or delete a layout, or read the titles of
your windows. If you do not answer within 50 seconds, it does not happen. An agent never gets a
picture of your screen from the app, and cannot change your settings, shortcuts or license.

The emergency shortcut also stops every agent, until you let them go on under **AI agents**. The same
screen shows what agents did. **Remove** takes an agent's key away.

These rules cover what an agent does through this app. If you let an agent control your mouse and
keyboard with another tool, it can do whatever you can do, also press **Allow** here.

## The app keeps running

Closing the window leaves the app in the tray (the menu bar on a Mac), so your overlays stay. Click
the icon for the most important commands, or **Quit** to end the app. In the settings you can choose
that closing the window ends it.

## Free and Pro

The free version has one overlay at a time, of a window or a region, with opacity, click-through,
freeze and the standard shortcuts. Pro has as many overlays as your computer can handle, whole
monitors, interactive mode, saved layouts, rounded corners, borders and shadows, magnification,
snapping, your own shortcuts, control by AI agents and more performance settings.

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
- **An AI agent says the app is not running.** Start the app, and check that **AI agents** is switched
  on. If you moved the app to another folder, remove the agent and add it again.
- **On a Mac you do not see an agent's question.** macOS hides it while another app fills the screen.
  Leave full screen and ask the agent again.
- **Ask for help** with the log file: **Settings, Help, Log file**. It holds no window titles and
  nothing from your screen.

## Privacy

The app has no account, no telemetry and no server. It goes online only to look for updates, which
you can switch off under **Settings, Updates**. A layout stores which windows it had and where, never
what was in them. AI agents reach the app only from this computer, and learn window titles only if you
allow it. What an agent learns can go to the company behind it.

Overlays marked **Sensitive** disappear while **Privacy mode** is on. On Windows they are also left
out of screen sharing and recordings where the other app respects that; from macOS 15 on that is not
possible.

## Remove the app

**Windows:** Settings, Apps, Installed apps, Universal Live Overlay, Uninstall. Tick **Delete the
application data** to remove your settings, layouts and license as well.

**macOS:** quit the app and move it from Applications to the Trash.
