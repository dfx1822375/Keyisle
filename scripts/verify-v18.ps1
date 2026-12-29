param([Parameter(Mandatory=$true)][string]$ExePath, [switch]$Capture, [ValidateSet('light','dark')][string]$Appearance='light')
$ErrorActionPreference = 'Stop'
$root = 'E:\CodexBuild\windows-password-manager\diagnostics'
$id = [Guid]::NewGuid().ToString('N')
$DataDir = Join-Path $root "v1.8-e2e\$id"
$shots = Join-Path $root 'v1.8-redesign-screenshots'
$env:PASSWORD_MANAGER_DATA_DIR = $DataDir
$env:PASSWORD_MANAGER_TEST_RUN_KEY = "Software\PasswordHelperTests\GUI-Readme-$id"
. (Join-Path $PSScriptRoot 'windows-test-helpers.ps1')
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Shot {
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd,IntPtr z,int x,int y,int w,int h,uint flags);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpi);
}
'@
[Shot]::SetThreadDpiAwarenessContext([IntPtr](-4)) | Out-Null
New-Item -ItemType Directory -Path $DataDir | Out-Null
Copy-Item -LiteralPath $ExePath -Destination $DataDir
$ExePath=Join-Path $DataDir (Split-Path $ExePath -Leaf)
if ($Capture) { New-Item -ItemType Directory -Force -Path $shots | Out-Null }
Set-Content "$DataDir\appearance.txt" $Appearance -Encoding Ascii
Set-Content "$DataDir\shortcut.txt" 'Ctrl+Alt+Shift+F19' -Encoding Ascii
# QR import accepts local disks only, including when the script runs from a WSL share.
$fixtures = Join-Path $PSScriptRoot '..\tests\fixtures'
foreach ($file in 'single.png','migration.png','migration-long.png') {
 Copy-Item -LiteralPath (Join-Path $fixtures $file) -Destination $DataDir
}
$single = Join-Path $DataDir 'single.png'
$multi = Join-Path $DataDir 'migration.png'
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
function NarrowWindow {
 $scale=[Shot]::GetDpiForWindow($hwnd)/96.0
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,(640*$scale),(600*$scale),0)) 'Resize failed'
 Pause 350
}
function TestPopupLayout($popup,$longTitle) {
 $scale=[Shot]::GetDpiForWindow([IntPtr]$popup.Current.NativeWindowHandle)/96.0
 $search=(WaitLabel $popup '^搜索账号$').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
 foreach ($case in @(@('nohitsxyz',0),@('北辰令牌',1),@('风铃相册',1),@('five.example',5),@('example.invalid',6),@('',7))) {
  $search.SetValue($case[0])
  $null=WaitLabel $popup ('^'+$case[1]+' 个结果$')
  Pause 250
  $rect=$popup.Current.BoundingRectangle
  $rows=[Math]::Min(5,[Math]::Max(1,$case[1]))
  Assert ([Math]::Abs($rect.Width-600*$scale) -le 2 -and [Math]::Abs($rect.Height-(191+56*$rows)*$scale) -le 2) "Wrong popup bounds for $($case[1]) results"
  if ($case[0] -eq "风铃相册") {
   $long=(WaitLabel $popup ('^'+[regex]::Escape($longTitle)+'$')).Current.BoundingRectangle
   Assert ($long.Width -gt 0 -and $long.Right -lt $rect.Right) 'Long title overflow'
  }
  if ($case[0] -eq "北辰令牌") {
   $row=(WaitLabel $popup '北辰令牌，').Current.BoundingRectangle
   $title=(WaitLabel $popup '^北辰令牌$').Current.BoundingRectangle
   Assert ($title.Height -gt 0 -and [Math]::Abs($row.Top+$row.Height/2-$title.Top-$title.Height/2) -le 2) 'Token-only title not centered'
  }
 }
 Write-Output "PASS $Appearance popup 0/1/5/6/7 results, token-only centering"
}
function TestCandidates {
 NarrowWindow
 foreach($cancel in @($true,$false)) {
  Button '从图片识码' 0
  DialogFile '选择两步验证二维码图片' (Join-Path $DataDir 'migration-long.png')
  $null=WaitLabel (Main) '请选择一个验证器（10）'
  if (!$cancel) {
   $first=WaitLabel (Main) 'LongDemo01.*6 位'
   $first.SetFocus()
   Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Candidates lost focus'
   SendTestKeys '{TAB 9}'
   Pause 450
  }
  $pattern=if ($cancel) {'LongDemo01.*6 位'} else {'LongDemo10.*6 位'}
  $last=WaitLabel (Main) $pattern
  $bounds=(Main).Current.BoundingRectangle
  Assert ($bounds.Width -eq 640*[Shot]::GetDpiForWindow($hwnd)/96 -and $bounds.Height -eq 600*[Shot]::GetDpiForWindow($hwnd)/96) 'Candidates enlarged window'
  Assert ($last.Current.BoundingRectangle.Right -le $bounds.Right) 'Candidate overflow'
  CheckSecrets (Main)
  if ($cancel) {
   Button '取消选择'
   Assert (!((Nodes (Main)).Current.Name -match 'LongDemo')) 'Cancelled candidates remain'
  } else {
   $last.SetFocus()
   Pause 300
   $last.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
   $null=WaitLabel (Main) '^已导入两步验证：.*L\*{3}@example.invalid'
   Button '两步验证密钥'
   Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Editor lost focus'
   SendTestKeys '^a{BACKSPACE}'
   Pause 350
   Assert (!((Nodes (Main)).Current.Name -match '已导入两步验证')) 'Stale import confirmation'
  }
 }
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1360,0)) 'Editor restore failed'
 Pause 350
 Write-Output 'PASS 640x600, ten long labels, cancellation, masked selection and manual clearing'
}
function TestToggle($name, [switch]$Keyboard) {
 $boxes=@(Nodes (Main) | Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::CheckBox -and $_.Current.Name -eq $name })
 Assert ($boxes.Count -eq 1) "Missing or duplicate checkbox: $name"
 $toggle=$boxes[0].GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
 $before=$toggle.Current.ToggleState
 $toggle.Toggle()
 Pause 180
 Assert ($toggle.Current.ToggleState -ne $before) "Cannot toggle: $name"
 $toggle.Toggle()
 Pause 180
 Assert ($toggle.Current.ToggleState -eq $before) "Cannot restore: $name"
 if ($Keyboard) {
  $boxes[0].SetFocus()
  Pause 150
  Assert ([Windows.Automation.AutomationElement]::FocusedElement.Current.Name -eq $name) 'Switch lost focus'
  SendTestKeys ' '
  Pause 200
  Assert ($toggle.Current.ToggleState -ne $before) 'Space did not toggle switch'
  SendTestKeys '{ENTER}'
  Pause 200
  Assert ($toggle.Current.ToggleState -eq $before) 'Enter did not restore switch'
 }
}
function TestPages {
 Button '设置'
 Assert (@(TestPaletteCombo).Count -eq 0) 'Duplicate picker'
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1380,1270,0)) 'Settings sizing failed'
 Pause 350
 SaveShot (Main) 'settings'
 $shortcut=(Edits)[0]
 Assert ($shortcut.Current.Name -eq '呼出快捷键') 'Shortcut is not the first edit'
 $scale=[Shot]::GetDpiForWindow($hwnd)/96.0
 Assert ([Math]::Abs($shortcut.Current.BoundingRectangle.Width - 148*$scale) -le 1) 'Shortcut capsule width'
 $value=$shortcut.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
 Assert ($value.Current.IsReadOnly -and $value.Current.Value -eq 'Ctrl+Alt+Shift+F19') 'Shortcut ValuePattern mismatch'
 Button '安全'
 TestToggle '窗口防截屏保护（阻止截图与录屏软件捕获界面）' -Keyboard
 foreach ($name in @('锁屏、睡眠或切换会话时立即锁定',
                     '敏感项快填复用 Windows 已解锁会话','退出程序后保持登录（下次启动免输主密码）')) {
  TestToggle $name
 }
 Button '启动与更新'
 foreach ($name in @('开机启动（当前 Windows 用户）','开机启动时留在托盘','启动后自动检查新版本（不上传本地数据）')) {
  TestToggle $name
 }
 Button '外观'
 Write-Output 'PASS shortcut read-only ValuePattern and seven settings TogglePatterns'
 foreach($name in @('青绿','经典蓝','柔和紫','石墨灰','暮光绯橙','森屿翠金','流金琥珀','极光青紫')) {
  Button $name
  $null=WaitLabel (Main) ('^当前：'+$name)
 }
 NarrowWindow
 Assert (@(TestPaletteCombo).Count -eq 1 -and !(TextExists '经典蓝')) 'Narrow picker fallback missing'
 SelectTestPalette 1
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1380,1020,0)) 'Restore failed'
 Pause 300
 Assert (TextExists '当前：经典蓝') 'Narrow palette selection failed'
 SelectTestPalette 4
 Button '返回账号列表'
 Button '批量选择'
 $account=WaitLabel (Main) '^选择账号 云笺工作台'
 $account.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
 $null=WaitLabel (Main) '^已选 1 个账号$'
 Button '退出批量选择'
 $target='山岚档案馆 · 长名称演示工作空间 · 资料管理与协作平台 · 企业项目与文档管理中心 · 华东分站'
 AddDemo $target 'hidden.demo' 'sensitive' '个人' '归档'
 (WaitLabel (Main) '华东分站，').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Pause 250
 Button '查看详情'
 $null=WaitLabel (Main) '^查看账号详情$'
 Assert ((TextExists $target) -and !((Nodes (Main)).Current.Name -match 'hidden.demo')) 'Verification target mismatch'
 $position=(WaitLabel (Main) '^打开 Windows 验证$').Current.BoundingRectangle
 foreach($pair in @(@('PIN / Hello','Windows PIN / Hello'),@('密码库主密码','验证主密码'),@('Windows 密码','打开 Windows 验证'))) {
  Button $pair[0]
  Assert ((WaitLabel (Main) ('^'+$pair[1]+'$')).Current.BoundingRectangle -eq $position) 'Verification action moved'
 }
 SaveShot (Main) 'verification'
 Button '取消验证'
 foreach($i in 1..3) {
  SetEdit 0 '松林画板'
  Button '编辑账号'
  SetEdit 1 "pine.demo$i"
  Button '保存账号' 650
 }
 SetEdit 0 ''
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1380,940,0)) 'Backup sizing failed'
 Button '备份管理'
 Assert (TextExists '从文件恢复…') 'File restore missing'
 $date=(WaitLabel (Main) '已选择，自动备份，').Current.Name.Split('，')[2]
 Button '恢复所选副本'
 $null=WaitLabel (Main) ('^恢复 自动备份 · '+[regex]::Escape($date))
 Button '取消备份操作'
 Button '批量选择'
 Assert (!(TextExists '从文件恢复…') -and !(TextExists '恢复所选副本')) 'Restore in batch mode'
 $boxes=@(Nodes (Main) | Where-Object {$_.Current.Name -like '选择备份 *'})
 Assert ($boxes.Count -eq 3) 'Unexpected backup list'
 $boxes[0].GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
 Pause 250
 $boxes[0].SetFocus()
 Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Backup manager lost focus'
 SendTestKeys '{TAB}'
 Pause 200
 Assert ([Windows.Automation.AutomationElement]::FocusedElement.Current.Name -eq $boxes[1].Current.Name) 'Tab skipped next backup'
 SendTestKeys ' '
 Pause 300
 $caption=WaitLabel (Main) '^已选 2 份备份$'
 $action=WaitLabel (Main) '^删除选中备份$'
 $a=$caption.Current.BoundingRectangle
 $b=$action.Current.BoundingRectangle
 Assert ([Math]::Abs($a.Top+$a.Height/2-$b.Top-$b.Height/2) -le 2) 'Batch count misaligned'
 SaveShot (Main) 'backup-manager'
 Button '退出批量选择'
 Button '返回账号列表'
 Write-Output 'PASS swatches, fallback, verification geometry, backup restore, batch UIA, Space and alignment'
}
function AddDemo($title,$user,$kind,$category,$tags) {
 Button '新增账号'
 Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1360,0)) 'Editor sizing failed'
 Pause 250
 SetEdit 0 $title
 SetEdit 1 $user
 if ($kind -ne 'migration') { SetEdit 2 'Demo-Pass!2026' }
 SetEdit 3 $category
 SetEdit 4 $tags
 if ($kind -eq 'clipboard') {
  SetEdit 5 'https://paper.example.invalid'
  SetEdit 6 '演示工作区'
 }
 if ($kind -notin @('clipboard','sensitive')) {
  SetEdit 5 'https://five.example.invalid'
 }
 if ($kind -eq 'sensitive') {
  TestToggle '包含符号'
  TestToggle '敏感项：填充、查看、编辑和删除前验证'
  (WaitLabel (Main) '^敏感项：').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
 }
 if ($kind -eq 'screen') {
  $image=[Drawing.Bitmap]::new($single)
  $qr=[Windows.Forms.Form]::new()
  try {
   $qr.FormBorderStyle='None'
   $qr.StartPosition='Manual'
   $qr.Location=[Drawing.Point]::new(($backdrop.Right-$image.Width-24),24)
   $qr.ClientSize=$image.Size
   $qr.BackgroundImageLayout='Center'
   $qr.BackgroundImage=$image
   $qr.TopMost=$true
   $qr.Show()
   $qr.Refresh()
   [Windows.Forms.Application]::DoEvents()
   [VaultTestNative]::SetForegroundWindow($hwnd) | Out-Null
   Pause 300
   [Windows.Forms.Application]::DoEvents()
   Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Test window lost focus before screen QR'
   Button '识别屏幕' 500
   $null=WaitLabel (Main) '^当前验证码预览$'
   Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Capture did not restore window'
   Write-Output 'PASS screen QR and window restoration'
  } finally {$qr.Dispose();$image.Dispose()}
 }
 if ($kind -eq 'clipboard') {
  $image=[Drawing.Bitmap]::new($single)
  try {[Windows.Forms.Clipboard]::SetImage($image)} finally {$image.Dispose()}
  Button '剪贴板识码'
  $null=WaitLabel (Main) '^当前验证码预览$'
  Assert ([Windows.Forms.Clipboard]::ContainsImage()) 'Clipboard image was changed'
  Write-Output 'PASS clipboard image and six-digit preview'
 }
 if ($kind -eq 'migration') {TestCandidates}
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
   Assert ([Shot]::SetWindowPos($hwnd,[IntPtr]::Zero,50,40,1440,1062,0)) 'Editor sizing failed'
   (WaitLabel (Main) '^保存账号$').SetFocus()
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
 Write-Output ("Testing $Appearance " + (Get-FileHash -LiteralPath $ExePath).Hash)
 $backdrop=[Windows.Forms.Form]::new()
 $backdrop.FormBorderStyle='None'
 $backdrop.StartPosition='Manual'
 $backdrop.Bounds=[Windows.Forms.Screen]::PrimaryScreen.Bounds
 $backdrop.BackColor=[Drawing.Color]::FromArgb(222,232,255)
 $backdrop.Show()
 [Windows.Forms.Application]::DoEvents()
 $demoFolder=Join-Path ([IO.Path]::GetPathRoot($DataDir)) 'Keyisle Demo Backups'
 New-Item -ItemType Directory -Path $demoFolder | Out-Null
 $createdFolder=$true
 [IO.File]::WriteAllText((Join-Path $DataDir 'backup-directory.txt'),$demoFolder)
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
 Assert (TextExists '账号已保存。') 'Missing save feedback'
 $y=(WaitLabel (Main) '云笺工作台.*已启用两步验证').Current.BoundingRectangle.Y
 Pause 4200
 Assert (!(TextExists '账号已保存。') -and (WaitLabel (Main) '云笺工作台.*已启用两步验证').Current.BoundingRectangle.Y -eq $y) 'List jumped or feedback persisted'
 Write-Output 'PASS transient save feedback without list movement'
 [VaultTestNative]::SetForegroundWindow($hwnd) | Out-Null
 Pause 200
 (WaitLabel (Main) '^搜索账号$').SetFocus()
 Assert ([VaultTestNative]::GetForegroundWindow() -eq $hwnd) 'Main lost focus'
 [Windows.Forms.SendKeys]::SendWait('+{F10}')
 Pause 250
 Button '置顶账号'
 AddDemo '星河邮局' 'starlight' 'single' '个人' '邮件,常用'
 AddDemo '北辰令牌' '' 'migration' '工作' '验证器'
 $longTitle='风铃相册 · Photo Library · 家庭共享空间 · Shared Albums · 年度旅行影集与照片归档 · Travel Archive'
 AddDemo $longTitle 'breeze' 'plain' '个人' '照片'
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
 $count='两步验证码剩余 \d+ 秒'
 $before=(WaitLabel (Main) $count).Current.Name
 Pause 1300
 Assert ((WaitLabel (Main) $count).Current.Name -ne $before) 'Frozen masked timer'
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
 if ($Appearance -eq 'dark') {
  $deadline=[DateTime]::UtcNow.AddSeconds(34)
  do {
   $timer=WaitLabel $popup $count
   if ($timer.Current.Name -match '剩余 10 秒') {break}
   Pause 140
  } while ([DateTime]::UtcNow -lt $deadline)
  Assert ($timer.Current.Name -match '剩余 10 秒') 'Countdown did not reach 10s'
  $ten=$timer.Current.BoundingRectangle
  $nine=(WaitLabel $popup '剩余 9 秒').Current.BoundingRectangle
  Assert ($ten.Width -gt 0 -and $ten -eq $nine) 'Countdown shifted at 10s to 9s'
  Write-Output 'PASS 10s to 9s countdown bounds'
 }
 CheckSecrets $popup
 Assert (!((Nodes $popup).Current.Name -match '\d{3,4} ?\d{3,4}')) 'Popup discloses a code'
 $null=WaitLabel $popup '回车默认填验证码'
 Assert (@((Nodes $popup).Current.Name -match '回车默认填验证码').Count -eq 1) 'Multiple defaults'
 $null=WaitLabel $popup '^填入密码$'
 SaveShot $popup 'quick-fill'
 TestPopupLayout $popup $longTitle
 (WaitLabel $popup '北辰令牌，').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Pause 600
 $null=WaitLabel $popup $count
 Assert (!((Nodes $popup).Current.Name -match '^填入(密码|两步验证码)$')) 'Alt action on token-only account'
 (WaitLabel $popup '松林画板，').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Pause 650
 Assert (!((Nodes $popup).Current.Name -match '^填入(密码|两步验证码)$')) 'Alt action on password-only account'
 Assert (!((Nodes $popup).Current.Name -match $count)) 'Countdown on password-only account'
 Assert ([VaultTestNative]::GetForegroundWindow() -eq [IntPtr]$popup.Current.NativeWindowHandle) 'Popup lost focus'
 $receiver.Dispose()
 $script:receiver=$null
 $null=WaitLabel $popup '^目标已失效'
 Assert ([VaultTestNative]::GetForegroundWindow() -eq [IntPtr]$popup.Current.NativeWindowHandle) 'Popup lost focus after target closed'
 [Windows.Forms.SendKeys]::SendWait('{ESC}')
 Pause 450
 $visible=[Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$cond) | Where-Object {$_.Current.Name -like '*快速填充*' -and !$_.Current.IsOffscreen}
 Assert (!$visible) 'Popup still visible'
 [VaultTestNative]::SetForegroundWindow($hwnd) | Out-Null
 Pause 350
 TestPages
 Write-Output 'PASS isolated vault, saved 2FA, UIA, Smart Enter, countdown, selection and hide'
} catch {
 Write-Output $_.ScriptStackTrace
 throw
} finally {
 if ($receiver) {$receiver.Dispose()}
 if ($backdrop) {$backdrop.Dispose()}
 if ($script:process -and !$script:process.HasExited) {
  if ($owner -eq $script:process.Id) {[VaultTestNative]::PostMessage($event,0x10,[IntPtr]::Zero,[IntPtr]::Zero) | Out-Null}
  if (!$script:process.WaitForExit(3000)) {$script:process.Kill()}
 }
 if ($createdFolder) {[IO.Directory]::Delete($demoFolder)}
}
