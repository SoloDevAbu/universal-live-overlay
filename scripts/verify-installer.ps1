# Checks the Windows installer on a CI machine, the way a customer uses it:
# install, first start, close to the tray, start again, install over the
# running app as an update does, uninstall, and uninstall with all data.
#
# It works the release build through Windows' accessibility interface, because
# that build has no debugging port for a WebDriver. The features themselves
# are covered by scripts/e2e-smoke.mjs; this is about what only the installed
# app can show. Screenshots go to the output folder.
#
#   powershell -File scripts/verify-installer.ps1 -Setup <setup.exe> -Output <folder> -LicenseKeyFile <file>
#
# Only for CI: it installs and removes the app and its data. ASCII only, or
# Windows PowerShell misreads the file.
param(
  [Parameter(Mandatory)] [string] $Setup,
  [Parameter(Mandatory)] [string] $Output,
  # A key that unlocks Pro in this build. Left out for a release, whose keys
  # only the owner can make.
  [string] $LicenseKeyFile
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $env:CI) { throw 'Only for CI: this installs and removes the app and its data.' }

Add-Type -Namespace Ulo -Name Mouse -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, System.UIntPtr extra);
'@
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing

$config = Get-Content (Join-Path $PSScriptRoot '../src-tauri/tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$name = $config.productName
$processName = 'universal-live-overlay'
$program = Join-Path $env:LOCALAPPDATA "$name\$processName.exe"
$uninstaller = Join-Path $env:LOCALAPPDATA "$name\uninstall.exe"
$data = Join-Path $env:APPDATA $config.identifier
$localData = Join-Path $env:LOCALAPPDATA $config.identifier
$log = Join-Path $localData 'logs\app.log'
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\$name.lnk"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$name"
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approvedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
New-Item -ItemType Directory -Force $Output | Out-Null

function Step([string] $text) { Write-Host "[installer] $text" }

function Assert([bool] $condition, [string] $what) {
  if (-not $condition) { throw "Not true: $what" }
  Write-Host "  ok  $what"
}

# Runs $test until it gives something, or fails after $seconds.
function WaitFor([string] $what, [scriptblock] $test, [int] $seconds = 60) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ($true) {
    $result = $null
    # A window can go away while it is being read.
    try { $result = & $test } catch { $problem = $_.Exception.Message }
    if ($result) { Write-Host "  ok  $what"; return $result }
    if ((Get-Date) -gt $deadline) {
      if (Get-Variable problem -ErrorAction SilentlyContinue) { Write-Host "  last error: $problem" }
      throw "Did not happen in $seconds seconds: $what"
    }
    Start-Sleep -Milliseconds 500
  }
}

function HasValue([string] $key, [string] $value) {
  $item = Get-Item $key -ErrorAction SilentlyContinue
  return ($null -ne $item) -and ($item.GetValueNames() -contains $value)
}

function AppProcesses { @(Get-Process $processName -ErrorAction SilentlyContinue) }

function Screenshot([string] $file) {
  try {
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $image = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($image)
    $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $image.Size)
    $image.Save((Join-Path $Output "$file.png"))
    $graphics.Dispose(); $image.Dispose()
  } catch {
    # A picture for people; the checks do not depend on it.
    Write-Host "  screenshot '$file' failed: $($_.Exception.Message)"
  }
}

# Whether Windows draws its frame around the captured screen: a yellow line
# along the left edge.
function HasYellowFrame {
  $line = New-Object System.Drawing.Bitmap 8, 1
  $canvas = [System.Drawing.Graphics]::FromImage($line)
  $middle = [int] ([System.Windows.Forms.Screen]::PrimaryScreen.Bounds.Height / 2)
  $canvas.CopyFromScreen(0, $middle, 0, 0, $line.Size)
  $canvas.Dispose()
  foreach ($x in 0..7) {
    $color = $line.GetPixel($x, 0)
    if ($color.R -gt 180 -and $color.G -gt 150 -and $color.B -lt 120) { return $true }
  }
  return $false
}

function MainWindow {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $byName = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::NameProperty, $name)
  foreach ($window in $root.FindAll([System.Windows.Automation.TreeScope]::Children, $byName)) {
    if (@(AppProcesses).Id -contains $window.Current.ProcessId) { return $window }
  }
}

# The first element in the app's window whose name matches, as a screen reader
# would find it. With $can, the first that can also be used that way, and then
# what comes back is the way to use it: a list item, the link in it and the
# text of the link all have the same name.
function Find([string] $pattern, $can) {
  $window = MainWindow
  if (-not $window) { return }
  $all = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants,
    [System.Windows.Automation.Condition]::TrueCondition)
  foreach ($element in $all) {
    if ($element.Current.Name -cnotmatch $pattern) { continue }
    if (-not $can) { return $element }
    $use = $null
    if ($element.TryGetCurrentPattern($can::Pattern, [ref] $use)) { return $use }
  }
}

function WaitForElement([string] $pattern, $can) {
  WaitFor "the window shows '$pattern'" { Find $pattern $can }
}

function Click([int] $x, [int] $y) {
  [Ulo.Mouse]::SetCursorPos($x, $y) | Out-Null
  Start-Sleep -Milliseconds 100
  [Ulo.Mouse]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 50
  [Ulo.Mouse]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}

# Presses the default button (Next, Install, Uninstall, Finish) of the installer
# or of the uninstaller it has opened, if one waits. Gives back its name.
function PressDefaultButton {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $windows = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ClassNameProperty, '#32770')
  $default = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::AutomationIdProperty, '1')
  try {
    foreach ($window in $root.FindAll([System.Windows.Automation.TreeScope]::Children, $windows)) {
      if ($window.Current.Name -notmatch "^$([regex]::Escape($name))") { continue }
      # A question, such as whether to close the app, belongs to the window it
      # is asked over, and that one waits meanwhile.
      $questions = @($window.FindAll([System.Windows.Automation.TreeScope]::Children, $windows))
      foreach ($part in $questions + $window) {
        $button = $part.FindFirst([System.Windows.Automation.TreeScope]::Children, $default)
        if (-not $button -or -not $button.Current.IsEnabled -or $button.Current.IsOffscreen) { continue }
        $label = $button.Current.Name
        # With the mouse, as a person does. These old dialogs can ignore a press
        # from outside while another window is the active one.
        try { $part.SetFocus() } catch { }
        $place = $button.Current.BoundingRectangle
        Click ([int] ($place.X + $place.Width / 2)) ([int] ($place.Y + $place.Height / 2))
        return $label
      }
    }
  } catch {
    # A page or window went away at that moment. The caller tries again.
  }
}

function Press([string] $pattern) {
  (WaitForElement $pattern ([System.Windows.Automation.InvokePattern])).Invoke()
}

function Choose([string] $pattern) {
  (WaitForElement $pattern ([System.Windows.Automation.SelectionItemPattern])).Select()
}

function NumberIn([string] $label) {
  (Find "^$label$" ([System.Windows.Automation.RangeValuePattern])).Current.Value
}

# Starts the helper of an AI agent and waits until it introduces itself. The
# released program has no console, so this shows that the agent hears it.
function StartAgentHelper {
  $start = New-Object System.Diagnostics.ProcessStartInfo $program, 'mcp'
  $start.UseShellExecute = $false
  $start.RedirectStandardInput = $true
  $start.RedirectStandardOutput = $true
  $helper = [System.Diagnostics.Process]::Start($start)
  $helper.StandardInput.WriteLine('{"jsonrpc":"2.0","id":1,"method":"initialize","params":' +
    '{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}')
  $helper.StandardInput.Flush()
  $line = $helper.StandardOutput.ReadLineAsync()
  Assert ($line.Wait(30000)) 'the helper answers'
  Assert ($line.Result -match '"serverInfo"') 'with what it is'
  return $helper
}

# The installer and the uninstaller end before the copy of themselves that
# does the work, so callers wait for the result and not for the process.
function RunInstaller([string[]] $arguments) {
  $process = Start-Process $Setup -ArgumentList $arguments -PassThru
  if (-not $process.WaitForExit(180000)) { throw 'The installer did not end within 3 minutes.' }
  Assert ($process.ExitCode -eq 0) "the installer ends well (code $($process.ExitCode))"
}

$keyIsShown = $false
try {
  Step 'install, without questions'
  RunInstaller '/S'
  Assert (Test-Path $program) 'the program is installed for this user'
  Assert (Test-Path $startMenu) 'the Start menu has an entry'
  Assert (Test-Path (Join-Path (Split-Path $program) 'THIRD_PARTY_NOTICES.txt')) 'the licenses of the libraries are there'
  $entry = Get-ItemProperty $uninstallKey
  Assert ($entry.Publisher -eq $config.bundle.publisher) "Windows lists it with its publisher ($($entry.Publisher))"
  Write-Host "  version $($entry.DisplayVersion), $([math]::Round((Get-Item $Setup).Length / 1MB, 1)) MB installer, $([math]::Round((Get-Item $program).Length / 1MB, 1)) MB program"
  # A computer without Microsoft's C++ runtime could not start it otherwise.
  $bytes = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($program))
  Assert (-not ($bytes -match '(?i)vcruntime140|msvcp140')) 'the program needs no C++ runtime of its own'

  # Where Windows 11 keeps the answers under Settings, Privacy & security,
  # Screenshot borders. Without one, this machine refuses.
  Step 'allow captures without the yellow frame'
  $borders = 'Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\graphicsCaptureWithoutBorder'
  foreach ($key in "HKLM:\$borders", "HKCU:\$borders", "HKCU:\$borders\NonPackaged") {
    if (-not (Test-Path $key)) { New-Item $key -Force | Out-Null }
    Write-Host "  $key was '$((Get-Item $key).GetValue('Value'))'"
    Set-ItemProperty $key Value Allow
  }

  Step 'first start: the introduction'
  Start-Process $program
  WaitForElement '^Welcome to ' | Out-Null
  Screenshot '1-first-start'
  Press '^Continue$'
  WaitForElement '^There is always a way back$' | Out-Null
  Press '^Continue$'
  $switch = WaitForElement '^Open at login$' ([System.Windows.Automation.TogglePattern])
  $switch.Toggle()
  WaitFor 'Windows starts the app at sign-in' { HasValue $runKey $name } | Out-Null
  $command = (Get-ItemProperty $runKey).$name
  Assert ($command -like "*$program*--autostart*") 'the entry starts the installed program'
  Press '^Look around first$'
  WaitForElement '^No overlays yet$' | Out-Null
  WaitForElement "^$([regex]::Escape($entry.DisplayVersion))$" | Out-Null
  Assert ((Get-Content $log -Raw) -match 'started') 'the log file is written'

  if ($LicenseKeyFile) {
    Step 'unlock Pro with the license key of this build'
    Press '^License\b'
    $field = WaitForElement '^License key$' ([System.Windows.Automation.ValuePattern])
    $keyIsShown = $true
    $field.SetValue((Get-Content $LicenseKeyFile -Raw).Trim())
    WaitFor 'the button takes the key' { (Find '^Unlock Pro$').Current.IsEnabled } | Out-Null
    Press '^Unlock Pro$'
    WaitForElement '^Purchase number$' | Out-Null
    $keyIsShown = $false
    Screenshot '2-pro'
  }

  Step 'draw a region on the live preview with the mouse, and make it an overlay'
  Press '^New capture$'
  Choose '^Screen region$'
  Choose '^Display 1'
  WaitForElement '^Drag on the preview over the part you want' | Out-Null
  Start-Sleep -Seconds 2
  # The native preview lies over the page here and has to let the mouse through.
  $heading = (WaitForElement '^Preview$').Current.BoundingRectangle
  $x = [int] $heading.Left + 120
  $y = [int] $heading.Bottom + 70
  [Ulo.Mouse]::SetCursorPos($x, $y) | Out-Null
  Start-Sleep -Milliseconds 300
  [Ulo.Mouse]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
  foreach ($part in 1..10) {
    [Ulo.Mouse]::SetCursorPos($x + 16 * $part, $y + 9 * $part) | Out-Null
    Start-Sleep -Milliseconds 40
  }
  Screenshot '3-drawing'
  [Ulo.Mouse]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
  WaitFor 'the drawn region is taken' { (NumberIn 'Left') -gt 0 -and (NumberIn 'Top') -gt 0 } | Out-Null
  WaitForElement '^Draw on the preview$' | Out-Null
  Start-Sleep -Seconds 1
  Screenshot '4-drawn'
  Press '^Create overlay$'
  WaitForElement '^Opacity$' | Out-Null
  Start-Sleep -Seconds 2
  Screenshot '5-overlay'
  Assert (-not (HasYellowFrame)) 'the captured screen has no yellow frame'

  Step 'closing the window leaves the app in the tray, a second start brings it back'
  $first = @(AppProcesses)[0].Id
  $window = MainWindow
  $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
  WaitFor 'the window is gone' { -not (MainWindow) } | Out-Null
  Start-Sleep -Seconds 2
  Assert (@(AppProcesses).Id -contains $first) 'the app still runs'
  Start-Process $program
  WaitFor 'the window is back' { MainWindow } | Out-Null
  WaitFor 'there is one app, the first one' {
    $running = @(AppProcesses)
    $running.Count -eq 1 -and $running[0].Id -eq $first
  } | Out-Null

  Step 'the helper of an AI agent runs next to the app, and ends with the agent'
  $helper = StartAgentHelper
  $helper.StandardInput.Close()
  Assert ($helper.WaitForExit(20000)) 'the helper has ended'
  Assert ($helper.ExitCode -eq 0) "without a problem (code $($helper.ExitCode))"
  # This one is still there when the update comes, and must not be in its way.
  $helper = StartAgentHelper

  Step 'install over the running app, with what the updater passes'
  RunInstaller '/P', '/UPDATE', '/R'
  WaitFor 'the app was started again' {
    $running = @(AppProcesses)
    $running.Count -eq 1 -and $running[0].Id -ne $first
  } | Out-Null
  WaitForElement '^No overlays yet$' | Out-Null
  Assert (-not (Find '^Welcome to ')) 'the introduction does not come back'
  if ($LicenseKeyFile) { WaitForElement '^(License )?Pro$' | Out-Null }
  Assert (HasValue $runKey $name) 'the app still starts at sign-in'
  Screenshot '6-after-update'

  Write-Host 'The log so far:'
  Get-Content $log | ForEach-Object { Write-Host "  $_" }

  Step 'open the installer of a new version by hand, and take what it offers'
  Set-ItemProperty $uninstallKey DisplayVersion '0.0.1'
  $installer = Start-Process $Setup -PassThru
  $pages = @()
  $deadline = (Get-Date).AddMinutes(2)
  while (-not $installer.HasExited) {
    if ((Get-Date) -gt $deadline) { throw "The installer does not end. Pages: $($pages -join ' > ')" }
    $page = PressDefaultButton
    if ($page -and $page -ne ($pages | Select-Object -Last 1)) { Screenshot "7-upgrade-$($pages.Count + 1)" }
    if ($page) { $pages += $page }
    Start-Sleep -Milliseconds 700
  }
  Write-Host "  buttons pressed: $($pages -join ' > ')"
  Assert (($pages -match 'Uninstall').Count -ge 1) 'the old version was uninstalled first'
  WaitForElement '^Overlays$' | Out-Null
  Assert ((Get-ItemProperty $uninstallKey).DisplayVersion -eq $entry.DisplayVersion) 'the new version is there'
  Assert (Test-Path $startMenu) 'the Start menu still has its entry'
  Assert (HasValue $runKey $name) 'Windows still starts the app at sign-in'

  Step 'uninstall while the app runs, keeping the data'
  # As Windows writes it when the user switches the entry in the Task Manager.
  if (-not (Test-Path $approvedKey)) { New-Item $approvedKey -Force | Out-Null }
  Set-ItemProperty $approvedKey $name ([byte[]] (2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)) -Type Binary
  Start-Process $uninstaller '/S'
  WaitFor 'Windows no longer lists the app' { -not (Test-Path $uninstallKey) } | Out-Null
  WaitFor 'the program folder is gone' { -not (Test-Path (Split-Path $program)) } | Out-Null
  Assert (@(AppProcesses).Count -eq 0) 'the app was closed'
  Assert (-not (Test-Path $startMenu)) 'the Start menu entry is gone'
  Assert (-not (HasValue $runKey $name)) 'Windows no longer starts it at sign-in'
  WaitFor 'nor remembers whether that was allowed' { -not (HasValue $approvedKey $name) } | Out-Null
  Assert (Test-Path (Join-Path $data 'app.db')) 'the settings are kept'

  Step 'install again and uninstall with all data'
  RunInstaller '/S'
  Start-Process $program
  WaitForElement '^No overlays yet$' | Out-Null
  Start-Process $uninstaller '/S', '/DELETEAPPDATA'
  WaitFor 'the program folder is gone' { -not (Test-Path (Split-Path $program)) } | Out-Null
  WaitFor 'the settings are gone' { -not (Test-Path $data) } | Out-Null
  WaitFor 'the log and the web view data are gone' { -not (Test-Path $localData) } | Out-Null

  Step 'done'
} catch {
  # The pictures can be downloaded by anyone.
  if (-not $keyIsShown) { Screenshot 'failure' }
  Write-Host "The app's processes: $((AppProcesses | ForEach-Object Id) -join ', ')"
  $window = try { MainWindow } catch { $null }
  if ($window) {
    $names = foreach ($element in $window.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)) { $element.Current.Name }
    Write-Host "What the window shows: $(($names | Where-Object { $_ }) -join ' | ')"
  }
  foreach ($folder in $data, $localData) {
    if (Test-Path $folder) {
      Write-Host "Left in ${folder}:"
      Get-ChildItem $folder -Recurse -File -ErrorAction SilentlyContinue |
        Select-Object -First 20 | ForEach-Object { Write-Host "  $($_.FullName)" }
    }
  }
  if (Test-Path $log) { Get-Content $log -Tail 40 }
  throw
}
