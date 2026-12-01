$ErrorActionPreference = 'Continue'
$E = 'C:\Users\Administrator\repos\nshgpui-runtime-proof\evidence'
Add-Type -AssemblyName System.Windows.Forms,System.Drawing

function Capture-Screen([string]$name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width,$b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size)
  $bmp.Save((Join-Path $E $name),[System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}
function Save-Agent([string]$name, [string[]]$argv) {
  $path = Join-Path $E $name
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  & gpui-agent @argv *> $path
  $code = $LASTEXITCODE
  $sw.Stop()
  $meta = "command=gpui-agent $($argv -join ' ')`nexit=$code`nelapsed_ms=$([math]::Round($sw.Elapsed.TotalMilliseconds,1))"
  [System.IO.File]::WriteAllText("$path.meta", $meta)
}
function Close-NativeMenu {
  [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
  Start-Sleep -Milliseconds 350
}

# Positive-path attempt: insertion and selection menus, then copy/delete/paste.
Save-Agent 'final-01-set-menu-proof.txt' @('set-value','@e58','menu-proof')
Start-Sleep -Milliseconds 500
Save-Agent 'final-02-open-insertion-menu.txt' @('press','@e58','--button','secondary','--no-read-back')
Start-Sleep -Milliseconds 1000
Capture-Screen 'insertion-menu.png'
Save-Agent 'final-03-insertion-menu.json' @('snapshot','--pretty')
Save-Agent 'final-03-insertion-menu-refs.txt' @('snapshot','--refs')
Save-Agent 'final-04-click-select-all.txt' @('click','system-text-menu-select-all')
Start-Sleep -Milliseconds 700
Save-Agent 'final-04-after-select-all.json' @('snapshot','--pretty')
Capture-Screen 'after-select-all.png'
Save-Agent 'final-05-open-selection-menu.txt' @('press','@e58','--button','secondary','--no-read-back')
Start-Sleep -Milliseconds 1000
Capture-Screen 'selection-menu.png'
Save-Agent 'final-06-selection-menu.json' @('snapshot','--pretty')
Save-Agent 'final-06-selection-menu-refs.txt' @('snapshot','--refs')
& 'C:\Users\Administrator\repos\nshgpui-runtime-proof\evidence\clipboard-generation.ps1' *> (Join-Path $E 'final-07-generation-before-copy.txt')
Save-Agent 'final-07-click-copy.txt' @('click','system-text-menu-copy')
& 'C:\Users\Administrator\repos\nshgpui-runtime-proof\evidence\clipboard-generation.ps1' *> (Join-Path $E 'final-07-generation-after-copy.txt')
Get-Clipboard *> (Join-Path $E 'final-07-clipboard-after-copy.txt')
Start-Sleep -Milliseconds 700
Save-Agent 'final-08-delete-selection.txt' @('key','@e58','Backspace')
Start-Sleep -Milliseconds 600
Save-Agent 'final-08-after-delete.json' @('snapshot','--pretty')
Save-Agent 'final-09-open-owned-paste-menu.txt' @('press','@e58','--button','secondary','--no-read-back')
Start-Sleep -Milliseconds 1000
Save-Agent 'final-09-owned-paste-menu.json' @('snapshot','--pretty')
Save-Agent 'final-09-click-owned-paste.txt' @('click','system-text-menu-paste')
Start-Sleep -Milliseconds 700
Save-Agent 'final-10-after-owned-paste.json' @('snapshot','--pretty')
Capture-Screen 'restored-paste.png'
Close-NativeMenu

# Negative path: overwrite the clipboard externally, then paste must be refused.
Set-Clipboard -Value 'foreign-proof'
'PowerShell Set-Clipboard wrote harmless text foreign-proof after the menu copy.' | Out-File (Join-Path $E 'final-11-foreign-clipboard-write.txt') -Encoding utf8
Save-Agent 'final-11-open-foreign-paste-menu.txt' @('press','@e58','--button','secondary','--no-read-back')
Start-Sleep -Milliseconds 1000
Save-Agent 'final-11-foreign-paste-menu.json' @('snapshot','--pretty')
Save-Agent 'final-12-click-foreign-paste.txt' @('click','system-text-menu-paste')
Start-Sleep -Milliseconds 700
Save-Agent 'final-12-after-foreign-paste.json' @('snapshot','--pretty')
Capture-Screen 'foreign-paste-refused.png'
Close-NativeMenu

# Password/PIN surface: the menu root may project, but it must expose no items.
Save-Agent 'final-13-set-password.txt' @('set-value','password','proof-pass')
Start-Sleep -Milliseconds 500
Save-Agent 'final-13-open-password-menu.txt' @('press','password','--button','secondary','--no-read-back')
Start-Sleep -Milliseconds 1000
Capture-Screen 'password-menu.png'
Save-Agent 'final-14-password-menu.json' @('snapshot','--pretty')
Save-Agent 'final-14-password-menu-refs.txt' @('snapshot','--refs')
Save-Agent 'final-15-password-copy-attempt.txt' @('click','system-text-menu-copy')
Close-NativeMenu
'flow-complete' | Out-File (Join-Path $E 'final-flow-status.txt') -Encoding utf8
