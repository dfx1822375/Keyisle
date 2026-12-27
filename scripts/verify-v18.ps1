param([Parameter(Mandatory=$true)][string]$ExePath, [switch]$Capture)
$ErrorActionPreference = 'Stop'
$root = 'E:\CodexBuild\windows-password-manager\diagnostics'
$id = [Guid]::NewGuid().ToString('N')
$DataDir = Join-Path $root "v1.8-e2e\$id"
$shots = Join-Path $root 'v1.8-screenshots'
$env:PASSWORD_MANAGER_DATA_DIR = $DataDir
$env:PASSWORD_MANAGER_TEST_RUN_KEY = "Software\PasswordHelperTests\GUI-Readme-$id"
. (Join-Path $PSScriptRoot 'windows-test-helpers.ps1')
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Shot {
 [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd,IntPtr z,int x,int y,int w,int h,uint flags);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpi);
}
'@
[Shot]::SetThreadDpiAwarenessContext([IntPtr](-4)) | Out-Null
New-Item -ItemType Directory -Path $DataDir | Out-Null
if ($Capture) { New-Item -ItemType Directory -Force -Path $shots | Out-Null }
Set-Content "$DataDir\appearance.txt" light -Encoding Ascii
Set-Content "$DataDir\shortcut.txt" 'Ctrl+Alt+Shift+F19' -Encoding Ascii
$fixtures = Join-Path $PSScriptRoot '..\tests\fixtures'
$single = (Resolve-Path "$fixtures\single.png").Path
$multi = (Resolve-Path "$fixtures\migration.png").Path
$script:process = $null
$script:receiver = $null

function Nodes($window) {
 $window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
}
function CheckSecrets($window) {
 foreach ($node in (Nodes $window)) {
  $pattern=$null
  $text=$node.Current.Name
  if ($node.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern,[ref]$pattern) -and !$node.Current.IsPassword) {
   $text += $pattern.Current.Value
  }
  Assert ($text -notmatch '^\d{3,4} ?\d{3,4}$') 'UIA exposed a live code'
  Assert ($text -notmatch 'JBSWY3DP|AEAQCAIB|AIBAEAQC|otpauth://totp/Keyisle|Demo-Pass!') 'UIA exposed a test secret'
 }
}
function WaitLabel($window,[string]$pattern) {
 for ($i=0;$i -lt 60;$i++) {
  $node=(Nodes $window | Where-Object { $_.Current.Name -match $pattern } | Select-Object -First 1)
  if ($node) { return $node }
  Pause 100
 }
 $messages=(Nodes $window | Where-Object {$_.Current.Name -match '图片|二维码|剪贴板|损坏|失败|无法|错误'}).Current.Name
 throw "Diagnostics $messages. Expected UI label missing: $pattern"
}
function SaveShot($window,[string]$name) {
 if (!$Capture) {return}
 Pause 500
 Assert ($window.Current.ProcessId -eq $script:process.Id) 'Wrong capture process'
 $r=$window.Current.BoundingRectangle
 $height=[int]$r.Height
 if ($name -eq 'quick-fill') {$height-=2}
 $bitmap=[Drawing.Bitmap]::new([int]$r.Width,$height,[Drawing.Imaging.PixelFormat]::Format24bppRgb)
 $g=[Drawing.Graphics]::FromImage($bitmap)
 try {
  Assert ([VaultTestNative]::GetForegroundWindow() -eq [IntPtr]$window.Current.NativeWindowHandle) 'Screenshot window lost foreground'
  $g.CopyFromScreen([int]$r.X,[int]$r.Y,0,0,$bitmap.Size)
  $bitmap.Save("$shots\$name.png",[Drawing.Imaging.ImageFormat]::Png)
 } finally {$g.Dispose();$bitmap.Dispose()}
}
function AddDemo($title,$user,$kind,$category,$tags) {
 Button '新增账号'
 SetEdit 0 $title
 SetEdit 1 $user
 if ($kind -ne 'migration') { SetEdit 2 'Demo-Pass!2026' }
 SetEdit 3 $category
 SetEdit 4 $tags
 if ($kind -eq 'clipboard') {
  SetEdit 5 'https://paper.example.invalid'
  SetEdit 6 '演示工作区'
 }
 if ($kind -eq 'sensitive') {
  (WaitLabel (Main) '^敏感项：').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
 }
 if ($kind -eq 'screen') {
  $image=[Drawing.Bitmap]::new($single)
  try {
   $backdrop.BackgroundImageLayout='Center'
   $backdrop.BackgroundImage=$image
   $backdrop.Refresh()
   [Windows.Forms.Application]::DoEvents()
   Button '识别屏幕' 500
   $null=WaitLabel (Main) '^当前验证码预览$'
   Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Capture did not restore window'
   Write-Output 'PASS screen QR and window restoration'
  } finally {$backdrop.BackgroundImage=$null;$backdrop.Refresh();$image.Dispose()}
 }
 if ($kind -eq 'clipboard') {
  $image=[Drawing.Bitmap]::new($single)
  try {[Windows.Forms.Clipboard]::SetImage($image)} finally {$image.Dispose()}
  Button '剪贴板识码'
  $null=WaitLabel (Main) '^当前验证码预览$'
  Assert ([Windows.Forms.Clipboard]::ContainsImage()) 'Clipboard image was changed'
  Write-Output 'PASS clipboard image and six-digit preview'
 }
 if ($kind -in @('single','migration')) {
  Button '从图片识码' 0
  $path=if ($kind -eq 'single') {$single} else {$multi}
  DialogFile '选择两步验证二维码图片' $path
  if ($kind -eq 'migration') {
   $first=WaitLabel (Main) 'Demo1.*6 位'
   $second=WaitLabel (Main) 'Demo2.*8 位'
   CheckSecrets (Main)
   $second.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
   $null=WaitLabel (Main) '^当前验证码预览$'
   Assert (!((Nodes (Main)).Current.Name -match 'Demo1.*6 位')) 'Stale candidate'
  } else {
   $null=WaitLabel (Main) '^当前验证码预览$'
   Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1026,0)) 'Editor sizing failed'
   SaveShot (Main) 'account-editor'
   Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1360,0)) 'Editor restore failed'
  }
  Write-Output "PASS file $kind and preview"
 }
 CheckSecrets (Main)
 Button '保存账号' 550
 $null=WaitLabel (Main) ([regex]::Escape($title))
}
try {
 Assert ([VaultTestNative]::FindWindow('KeyisleReadmeEvents','KeyisleReadmeEvents') -eq [IntPtr]::Zero) 'Another screenshot run is active'
 $binary=[Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($ExePath))
 Assert ($binary.Contains('KeyisleReadmeEvents')) 'This build lacks isolated GUI test support'
 $binary=$null
 $backdrop=[Windows.Forms.Form]::new()
 $backdrop.FormBorderStyle='None'
 $backdrop.StartPosition='Manual'
 $backdrop.Bounds=[Windows.Forms.Screen]::PrimaryScreen.Bounds
 $backdrop.BackColor=[Drawing.Color]::FromArgb(222,232,255)
 $backdrop.Show()
 [Windows.Forms.Application]::DoEvents()
 StartApp
 $event=[VaultTestNative]::FindWindow('KeyisleReadmeEvents','KeyisleReadmeEvents')
 [uint32]$owner=0
 [VaultTestNative]::GetWindowThreadProcessId($event,[ref]$owner) | Out-Null
 Assert ($owner -eq $script:process.Id) 'Isolated event window missing'
 SetEdit 0 'Only-Demo!2026-Local'
 SetEdit 1 'Only-Demo!2026-Local'
 Button '创建密码库' 1800
 $hwnd=[IntPtr](Main).Current.NativeWindowHandle
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1360,0)) 'Failed to size window'
 Pause 400
 AddDemo '云笺工作台' 'paper.demo' 'clipboard' '工作' '协作,常用'
 $row=WaitLabel (Main) '云笺工作台.*已启用两步验证'
 (WaitLabel (Main) '^搜索账号$').SetFocus()
 Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Main lost focus'
 [Windows.Forms.SendKeys]::SendWait('+{F10}')
 Pause 250
 Button '置顶账号'
 AddDemo '星河邮局' 'starlight' 'single' '个人' '邮件,常用'
 AddDemo '北辰令牌' 'orbit.demo' 'migration' '工作' '验证器'
 AddDemo '风铃相册' 'breeze' 'plain' '个人' '照片'
 AddDemo '山岚档案馆' 'mist.demo' 'sensitive' '个人' '归档'
 AddDemo '远帆书房' 'sail.demo' 'screen' '学习' '阅读'
 AddDemo '松林画板' 'pine' 'plain' '工作' '设计'
 CheckSecrets (Main)
 (WaitLabel (Main) '云笺工作台.*已置顶').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Pause 300
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1380,1020,0)) 'Main sizing failed'
 Pause 1200
 Button '查看详情'
 $null=WaitLabel (Main) '两步验证码（2FA）'
 CheckSecrets (Main)
 SaveShot (Main) 'account-details'
 Button '返回账号列表'
 Assert (!(TextExists '账号已保存。')) 'Save banner still visible'
 $cursor=[Windows.Forms.Cursor]::Position
 try {
  if ($Capture) {[Windows.Forms.Cursor]::Position=[Drawing.Point]::new(25,25)}
  SaveShot (Main) 'preview'
 } finally {
  if ($Capture) {[Windows.Forms.Cursor]::Position=$cursor}
 }
 $script:receiver=[Windows.Forms.Form]::new()
 $receiver.Text='演示登录 · 两步验证'
 $field=[Windows.Forms.TextBox]::new()
 $receiver.Controls.Add($field)
 $receiver.BackColor=$backdrop.BackColor
 $receiver.StartPosition='CenterScreen'
 $receiver.Show()
 [VaultTestNative]::SetForegroundWindow($receiver.Handle) | Out-Null
 $field.Focus() | Out-Null
 [Windows.Forms.Application]::DoEvents()
 Pause 250
 Assert ([VaultTestNative]::GetForegroundWindow() -eq $receiver.Handle) 'Demo target lost focus'
 [VaultTestNative]::PostMessage($event,0x312,[IntPtr]1,[IntPtr]::Zero) | Out-Null
 Pause 700
 $cond=[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$script:process.Id)
 $popup=[Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$cond) | Where-Object {$_.Current.Name -like '*快速填充*'} | Select-Object -First 1
 Assert ($null -ne $popup) 'Popup missing'
 $count='两步验证码剩余 \d+ 秒'
 $before=(WaitLabel $popup $count).Current.Name
 Pause 1250
 Assert ((WaitLabel $popup $count).Current.Name -ne $before) 'Frozen countdown'
 CheckSecrets $popup
 Assert (!((Nodes $popup).Current.Name -match '\d{3,4} ?\d{3,4}')) 'Popup discloses a code'
 $null=WaitLabel $popup '回车默认填验证码'
 SaveShot $popup 'quick-fill'
 (WaitLabel $popup '松林画板，').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Pause 650
 Assert (!((Nodes $popup).Current.Name -match $count)) 'Countdown on password-only account'
 Assert ([VaultTestNative]::GetForegroundWindow() -eq [IntPtr]$popup.Current.NativeWindowHandle) 'Popup lost focus'
 [Windows.Forms.SendKeys]::SendWait('{ESC}')
 Pause 450
 $visible=[Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$cond) | Where-Object {$_.Current.Name -like '*快速填充*' -and !$_.Current.IsOffscreen}
 Assert (!$visible) 'Popup still visible'
 Write-Output 'PASS isolated vault, saved 2FA, UIA, Smart Enter, countdown, selection and hide'
} finally {
 if ($receiver) {$receiver.Dispose()}
 if ($backdrop) {$backdrop.Dispose()}
 if ($script:process -and !$script:process.HasExited) {
  if ($owner -eq $script:process.Id) {[VaultTestNative]::PostMessage($event,0x10,[IntPtr]::Zero,[IntPtr]::Zero) | Out-Null}
  if (!$script:process.WaitForExit(3000)) {$script:process.Kill()}
 }
}
