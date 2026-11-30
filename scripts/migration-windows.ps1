param([Parameter(Mandatory=$true)][string]$ExePath,[Parameter(Mandatory=$true)][string]$DataDir)
. (Join-Path $PSScriptRoot 'windows-test-helpers.ps1')
function Pause([int]$ms=300) {
 $watch=[Diagnostics.Stopwatch]::StartNew()
 while($watch.ElapsedMilliseconds -lt $ms){[Windows.Forms.Application]::DoEvents();Start-Sleep -Milliseconds 15}
}
$names=[Windows.Automation.AutomationElement]::NameProperty
$types=[Windows.Automation.AutomationElement]::ControlTypeProperty
function ImportPreview($file) {
 Button '更多';Button '导入 CSV' 100;DialogFile '选择要导入的 CSV' $file
 for($i=0;$i -lt 40 -and (TextExists '正在识别账号…');$i++){Pause 100}
 Assert (TextExists '可导入 3 条   ·   重复 2 条   ·   不适用 1 条') 'Wrong preview totals'
}
function AssertFocus([string]$expected) {
 $actual=[Windows.Automation.AutomationElement]::FocusedElement.Current.Name
 Assert ($actual -eq $expected) "Expected focus on '$expected', got '$actual'"
}
function TestKeePassFormatFocus([string]$file) {
 $rfc='标准 CSV（RFC 双引号转义）'
 $legacy='KeePass CSV (1.x) 反斜杠转义'
 foreach($format in @($rfc,$legacy)) {
  Button '更多';Button '导入 CSV' 100;DialogFile '选择要导入的 CSV' $file
  for($i=0;$i -lt 40 -and !(TextExists $rfc);$i++){Pause 100}
  AssertFocus '取消导入'
  if($format -eq $rfc){[Windows.Forms.SendKeys]::SendWait('{TAB}')}
  else{[Windows.Forms.SendKeys]::SendWait('+{TAB}')}
  Pause 150;AssertFocus $format
  [Windows.Forms.SendKeys]::SendWait('{ENTER}');Pause 200
  Assert (TextExists '可导入 1 条   ·   重复 0 条   ·   不适用 0 条') 'Wrong KeePass format preview totals'
  AssertFocus '取消导入'
  [Windows.Forms.SendKeys]::SendWait('{TAB}');Pause 150;AssertFocus '备份并导入'
  [Windows.Forms.SendKeys]::SendWait('{TAB}');Pause 150;AssertFocus '取消导入'
  [Windows.Forms.SendKeys]::SendWait('+{TAB}');Pause 150;AssertFocus '备份并导入'
  [Windows.Forms.SendKeys]::SendWait('{ESC}');Pause 250
  Assert (!(TextExists '导入 CSV 预览') -and (TextExists '1 个账号')) 'Escape did not cancel KeePass preview'
 }
 Write-Output 'PASS: choosing either KeePass format restores modal focus, Tab stays inside, and Escape cancels.'
}
function OpenQuickFill {
 $form.Show();$form.Activate();$receiver.Focus()|Out-Null
 [VaultTestNative]::SetForegroundWindow($form.Handle)|Out-Null;Pause 180
 Assert ([VaultTestNative]::GetForegroundWindow() -eq $form.Handle) 'Unexpected fill target'
 [Windows.Forms.SendKeys]::SendWait('^%p');Pause 450
 $condition=[Windows.Automation.AndCondition]::new(
  [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$script:process.Id),
  [Windows.Automation.PropertyCondition]::new($names,'Keyisle · 快速填充'))
 $popup=[Windows.Automation.AutomationElement]::RootElement.FindFirst([Windows.Automation.TreeScope]::Children,$condition)
 Assert ($null -ne $popup -and [VaultTestNative]::GetForegroundWindow() -eq [IntPtr]$popup.Current.NativeWindowHandle) 'Quick fill lost focus'
 return $popup
}
function Selected($popup,[string]$title) {
 $rows=@(Visible $popup $types ([Windows.Automation.ControlType]::Button) | Where-Object {$_.Current.Name.StartsWith('已选择，')})
 Assert ($rows.Count -eq 1 -and $rows[0].Current.Name.StartsWith("已选择，$title，")) "Expected $title as first result"
}
function Search($popup,[string]$text) {
 $edit=@(Visible $popup $names '搜索账号')[0]
 $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($text);Pause 180
}
Assert (!(Test-Path -LiteralPath $DataDir)) 'Use an isolated new directory'
Assert ([VaultTestNative]::FindWindow('PasswordManagerPrototypeEvents','PasswordManagerPrototypeEvents') -eq [IntPtr]::Zero) 'Existing Keyisle instance'
New-Item -ItemType Directory -Path $DataDir|Out-Null
$env:PASSWORD_MANAGER_DATA_DIR=$DataDir
[IO.File]::WriteAllText((Join-Path $DataDir 'lock-settings.txt'),"5`nvault`n")
$master='GUI-Master-Only!2026'
$csv=Join-Path $DataDir 'synthetic.csv'
[IO.File]::WriteAllText($csv,@'
name,url,username,password,note
alpha,https://alpha.example,demo,Duplicate-Only!,
GitHub,https://github.com/login,git.demo,Git-Only!,
GitHub,https://github.com/login,git.demo,Duplicate-Only!,
Company Mail,https://mail.example,mail.demo,Mail-Only!,
Other,https://other.example,other.demo,Other-Only!,
Empty,https://empty.example,empty.demo,,
'@)
$keepass=Join-Path $DataDir 'synthetic-keepass.csv'
[IO.File]::WriteAllText($keepass,@'
"Account","Login Name","Password","Web Site"
"Demo","demo","sample\\password","https://keepass.example"
'@)
$form=[Windows.Forms.Form]::new();$form.Text='Sign in to GitHub - Chromium';$form.Width=460;$form.Height=160
$receiver=[Windows.Forms.TextBox]::new();$receiver.SetBounds(20,20,360,30);$form.Controls.Add($receiver)
try {
 StartApp;SetEdit 0 $master;SetEdit 1 $master;Button '创建密码库' 1400
 Button '新增账号';SetEdit 0 'Alpha';SetEdit 1 'demo';SetEdit 2 'Existing-Only!';Button '保存账号'
 TestKeePassFormatFocus $keepass
 ImportPreview $csv
 Assert (@(Visible (Main) $names 'Git-Only!').Count -eq 0) 'Preview exposed imported password in accessibility tree'
 Button '取消导入'
 Assert (!(Test-Path (Join-Path $DataDir 'backups')) -and (TextExists '1 个账号')) 'Cancel changed the vault'
 ImportPreview $csv;SessionLock
 Assert ((TextExists '解锁密码库') -and !(TextExists '导入 CSV 预览')) 'Lock did not discard the preview'
 Assert (!(Test-Path (Join-Path $DataDir 'backups'))) 'Locking during preview wrote a backup'
 Unlock $master
 ImportPreview $csv;Button '备份并导入' 1400
 Assert ((TextExists '4 个账号') -and @(Get-ChildItem (Join-Path $DataDir 'backups') -Filter 'auto-*.db').Count -eq 1) 'Import count or backup count incorrect'
 Write-Output 'PASS: CSV preview counts, cancel, deduplication, and one backup before import.'
 Button '收起';$popup=OpenQuickFill
 Selected $popup 'GitHub'
 Search $popup 'Company Mail';Selected $popup 'Company Mail'
 [Windows.Forms.SendKeys]::SendWait('+{F10}');Pause 200
 $pin=@(Visible $popup $names '置顶账号')[0]
 Assert ($null -ne $pin) 'Pin action missing from quick fill'
 $pin.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke();Pause 300
 Selected $popup 'Company Mail'
 [Windows.Forms.SendKeys]::SendWait('{ESC}');Pause 350
 $popup=OpenQuickFill;Selected $popup 'Company Mail'
 Search $popup 'GitHub';Selected $popup 'GitHub'
 [Windows.Forms.SendKeys]::SendWait('{ESC}');Pause 350
 StopApp;StartApp;Unlock $master;Button '收起'
 $popup=OpenQuickFill;Selected $popup 'Company Mail'
 [Windows.Forms.SendKeys]::SendWait('+{F10}');Pause 200
 $pin=@(Visible $popup $names '取消置顶')[0]
 Assert ($null -ne $pin) 'Persisted pin is not reflected in the account menu'
 $pin.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke();Pause 260
 [Windows.Forms.SendKeys]::SendWait('{ESC}');Pause 350
 $popup=OpenQuickFill;Selected $popup 'GitHub'
 Write-Output 'PASS: title ranking, sticky pins, explicit search relevance, and removing a pin.'
} finally {StopApp;$form.Dispose()}
