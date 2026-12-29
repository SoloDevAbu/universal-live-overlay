# Tests on real computers

What the CI machines cannot show, because they have no graphics card, no second monitor and nobody
who looks. The [short list](#short-list) is for every version. The [full list](#full-list) is for
the first release and after changes to capture, rendering or windows.

Note the version (bottom left in the app), the system, the graphics card and the monitors with
their scaling. If something fails, attach the log: Settings, Help, Log file.

## What is already checked on CI

Every pull request: capture, rendering, overlays, layouts, shortcuts, licensing and updates in
tests on Windows and macOS, and the main flow in the real app on Windows without a network. Every
installer: a silent install, the first start, opening at sign-in, Pro, closing to the tray,
installing over the running app, and uninstalling with and without the data (Windows); the disk
image, the first start, quitting and replacing the app (macOS); the helper for AI agents (both).

## Short list

1. Install, start, go through the introduction.
2. Overlay of a window with a playing video: smooth, no flicker, in the right place when dragged.
3. Overlay of a region. Drag, resize, freeze, close it with its own buttons.
4. Click-through on, click the window below, then the emergency shortcut
   (Ctrl+Alt+Shift+Backspace, on a Mac Control+Option+Shift+Delete).
5. Close the window, use the tray icon, quit from the tray.
6. Enter a license key. Save a layout, close all overlays, open the layout.
7. Install the next version over this one. Settings, layouts and license are still there.
8. Add an AI agent (**AI agents**), ask it for an overlay, then for click-through on it. The app asks
   you, above everything else on the screen.
9. Uninstall.

## Full list

### Both systems

- Two monitors with different scaling: drag an overlay from one to the other. It keeps its size,
  stays under the pointer, and its picture stays sharp.
- Unplug a monitor with an overlay on it, and plug it in again. The same with a dock that has two
  identical monitors.
- Change the scaling and the resolution while overlays are open.
- Sleep and wake with overlays open.
- Close the source window and open it again. The overlay finds it, or asks.
- A video with copy protection: black or missing, and no crash.
- Four overlays for an hour while working: look at the memory and processor use at the start and
  at the end.
- Interactive mode: click and scroll in a browser, an Office program, the file manager and an
  Electron app such as VS Code. Hover over buttons, where the source can flicker.
- Share the screen in a meeting with a sensitive overlay open. On Windows and up to macOS 14 the
  others do not see it. From macOS 15 on they do, unless privacy mode is on.
- An AI agent asks for something while another app is in front, while the app is closed to the tray,
  while its window is open behind another one, on another desktop (Mac: Space), and while a
  full-screen program runs (not on a Mac, where macOS hides it then). The question can be seen, what you type goes on to the
  program you were in, and afterwards the window is back where it was. Emergency recovery during
  the question: it goes away and the agent can do nothing more.
- An update from one version to the next inside the app, with overlays open.
- The main flow with a screen reader (Narrator, VoiceOver) and with a contrast theme.

### Windows

- Windows 10 22H2 and Windows 11. On Windows 10 an overlay of a whole monitor should rest
  while the screen stands still: note its processor use with the task manager open. On Windows 11
  no yellow frame may show around a captured window or screen.
- Shadows and mouse pointers at the edges of an overlay.
- A keyboard layout with AltGr (Polish, German, US-International): typing AltGr+Shift+N and T must
  not trigger the shortcuts. If it does, the defaults need another choice for such layouts.
- Restart with "Open at login" on, with and without "Start minimized".
- A store app, a program run as administrator, a window on another virtual desktop, a remote
  desktop session.

### macOS

- The first start on a Mac that has never had the app: the introduction, the screen recording
  permission refused, then allowed, then taken away while the app runs.
- The Accessibility permission when interactive mode is first used.
- Command+Q with overlays open: they close and the app ends.
- Retina and an external display with another scaling, an HDR display, another Space.
- Shadows follow the rounded corners.
- Open and close 100 overlays, more than eight at once: whether the memory grows by about half a
  megabyte for each one, as it does on the CI Mac.
