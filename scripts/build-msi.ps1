param([string]$Version = '0.1.5')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$package = Join-Path $root "dist\LiteCADViewer-$Version-windows-x64"
$output = Join-Path $root "dist\LiteCADViewer-$Version-windows-x64-setup.msi"
$stage = Join-Path $env:TEMP ('litecad-msi-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
$installer = New-Object -ComObject WindowsInstaller.Installer
function Invoke-Com($Object, [string]$Method, [object[]]$Arguments) {
    switch ($Method) {
        OpenDatabase { $Object.OpenDatabase([string]$Arguments[0], [int]$Arguments[1]) }
        OpenView { $Object.OpenView([string]$Arguments[0]) }
        Execute { if ($Arguments.Count) { $Object.Execute($Arguments[0]) } else { $Object.Execute() } }
        Close { $Object.Close() }
        CreateRecord { $Object.CreateRecord([int]$Arguments[0]) }
        SetStream { $Object.SetStream([int]$Arguments[0], [string]$Arguments[1]) }
        Persist { $Object.Persist() }
        Commit { $Object.Commit() }
        default { throw "Unsupported COM method: $Method" }
    }
}
function Set-Com($Object, [string]$Property, [object[]]$Arguments) {
    if ($Property -eq 'StringData') { $Object.StringData([int]$Arguments[0]) = [string]$Arguments[1] }
    elseif ($Property -eq 'Property') { $Object.Property([int]$Arguments[0]) = $Arguments[1] }
    else { throw "Unsupported COM property: $Property" }
}
function Get-Com($Object, [string]$Property, [object[]]$Arguments) {
    if ($Property -eq 'SummaryInformation') { $Object.SummaryInformation([int]$Arguments[0]) }
    else { throw "Unsupported COM property: $Property" }
}
$buildMsi = Join-Path $stage 'setup.msi'
$db = Invoke-Com $installer OpenDatabase @($buildMsi, 3)
function Sql([string]$Query) {
    $view = Invoke-Com $db OpenView @($Query)
    Invoke-Com $view Execute @() | Out-Null
    Invoke-Com $view Close @() | Out-Null
}
function Row([string]$Table, [object[]]$Values) {
    $sqlValues = $Values | ForEach-Object { if ($null -eq $_) { 'NULL' } elseif ($_ -is [int]) { "$_" } else { "'" + ([string]$_).Replace("'", "''") + "'" } }
    $names = switch ($Table) {
        Property { 'Property,Value' }
        Directory { 'Directory,Directory_Parent,DefaultDir' }
        Component { 'Component,ComponentId,Directory_,Attributes,Condition,KeyPath' }
        Feature { 'Feature,Feature_Parent,Title,Description,Display,Level,Directory_,Attributes' }
        FeatureComponents { 'Feature_,Component_' }
        File { 'File,Component_,FileName,FileSize,Version,Language,Attributes,Sequence' }
        Media { 'DiskId,LastSequence,DiskPrompt,Cabinet,VolumeLabel,Source' }
        Registry { 'Registry,Root,Key,Name,Value,Component_' }
        RemoveRegistry { 'RemoveRegistry,Root,Key,Name,Component_' }
        Shortcut { 'Shortcut,Directory_,Name,Component_,Target,Arguments,Description,Hotkey,Icon_,IconIndex,ShowCmd,WkDir' }
        Upgrade { 'UpgradeCode,VersionMin,VersionMax,Language,Attributes,Remove,ActionProperty' }
        InstallExecuteSequence { 'Action,Condition,Sequence' }
        InstallUISequence { 'Action,Condition,Sequence' }
        TextStyle { 'TextStyle,FaceName,Size,Color,StyleBits' }
        Dialog { 'Dialog,HCentering,VCentering,Width,Height,Attributes,Title,Control_First,Control_Default,Control_Cancel' }
        Control { 'Dialog_,Control,Type,X,Y,Width,Height,Attributes,Property,Text,Control_Next,Help' }
        ControlEvent { 'Dialog_,Control_,Event,Argument,Condition,Ordering' }
        default { throw "Unknown MSI table: $Table" }
    }
    $columns = $names.Split(',') | ForEach-Object { '`' + $_ + '`' }
    $query = 'INSERT INTO `' + $Table + '` (' + ($columns -join ',') + ') VALUES (' + ($sqlValues -join ',') + ')'
    try { Sql $query } catch { throw "MSI SQL failed: $query -- $_" }
}
function Stream([string]$Table, [string]$Name, [string]$Path) {
    $view = Invoke-Com $db OpenView @("INSERT INTO $Table (Name, Data) VALUES (?, ?)")
    $record = Invoke-Com $installer CreateRecord @(2)
    Set-Com $record StringData @(1, $Name)
    Invoke-Com $record SetStream @(2, $Path) | Out-Null
    Invoke-Com $view Execute @($record) | Out-Null
    Invoke-Com $view Close @() | Out-Null
}
Sql 'CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` CHAR(0) LOCALIZABLE PRIMARY KEY `Property`)'
Sql 'CREATE TABLE `Directory` (`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` CHAR(255) NOT NULL LOCALIZABLE PRIMARY KEY `Directory`)'
Sql 'CREATE TABLE `Component` (`Component` CHAR(72) NOT NULL, `ComponentId` CHAR(38), `Directory_` CHAR(72) NOT NULL, `Attributes` SHORT NOT NULL, `Condition` CHAR(255), `KeyPath` CHAR(72) PRIMARY KEY `Component`)'
Sql 'CREATE TABLE `Feature` (`Feature` CHAR(38) NOT NULL, `Feature_Parent` CHAR(38), `Title` CHAR(64) LOCALIZABLE, `Description` CHAR(255) LOCALIZABLE, `Display` SHORT, `Level` SHORT NOT NULL, `Directory_` CHAR(72), `Attributes` SHORT NOT NULL PRIMARY KEY `Feature`)'
Sql 'CREATE TABLE `FeatureComponents` (`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Feature_`, `Component_`)'
Sql 'CREATE TABLE `File` (`File` CHAR(72) NOT NULL, `Component_` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL LOCALIZABLE, `FileSize` LONG NOT NULL, `Version` CHAR(72), `Language` CHAR(20), `Attributes` SHORT, `Sequence` LONG NOT NULL PRIMARY KEY `File`)'
Sql 'CREATE TABLE `Media` (`DiskId` SHORT NOT NULL, `LastSequence` LONG NOT NULL, `DiskPrompt` CHAR(64) LOCALIZABLE, `Cabinet` CHAR(255), `VolumeLabel` CHAR(32), `Source` CHAR(72) PRIMARY KEY `DiskId`)'
Sql 'CREATE TABLE `Registry` (`Registry` CHAR(72) NOT NULL, `Root` SHORT NOT NULL, `Key` CHAR(255) NOT NULL LOCALIZABLE, `Name` CHAR(255) LOCALIZABLE, `Value` CHAR(0) LOCALIZABLE, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Registry`)'
Sql 'CREATE TABLE `RemoveRegistry` (`RemoveRegistry` CHAR(72) NOT NULL, `Root` SHORT NOT NULL, `Key` CHAR(255) NOT NULL LOCALIZABLE, `Name` CHAR(255) LOCALIZABLE, `Component_` CHAR(72) NOT NULL PRIMARY KEY `RemoveRegistry`)'
Sql 'CREATE TABLE `Shortcut` (`Shortcut` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, `Name` CHAR(128) NOT NULL LOCALIZABLE, `Component_` CHAR(72) NOT NULL, `Target` CHAR(255) NOT NULL, `Arguments` CHAR(255), `Description` CHAR(255) LOCALIZABLE, `Hotkey` SHORT, `Icon_` CHAR(72), `IconIndex` SHORT, `ShowCmd` SHORT, `WkDir` CHAR(72) PRIMARY KEY `Shortcut`)'
Sql 'CREATE TABLE `Icon` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)'
Sql 'CREATE TABLE `Upgrade` (`UpgradeCode` CHAR(38) NOT NULL, `VersionMin` CHAR(20), `VersionMax` CHAR(20), `Language` CHAR(255), `Attributes` LONG NOT NULL, `Remove` CHAR(255), `ActionProperty` CHAR(72) NOT NULL PRIMARY KEY `UpgradeCode`, `VersionMin`, `VersionMax`, `Language`, `Attributes`)'
foreach ($table in @('InstallExecuteSequence', 'InstallUISequence')) { Sql ('CREATE TABLE `' + $table + '` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)') }
$productCode = '{' + [guid]::NewGuid().ToString().ToUpperInvariant() + '}'
$upgradeCode = '{7597ADAB-260C-4ACD-84E3-D23AB885FF81}'
@{
    ProductCode=$productCode; UpgradeCode=$upgradeCode; ProductName='LiteCADViewer'; ProductVersion=$Version;
    ProductLanguage='1033'; Manufacturer='Dennis-pan'; INSTALLLEVEL='1'; ARPPRODUCTICON='viewer.ico';
    ARPNOMODIFY='1'; ARPURLINFOABOUT='https://github.com/Dennis-pan-x/LiteCADViewer';
    SecureCustomProperties='PREVIOUSVERSIONS'; CREATE_SHORTCUTS='1'; MSIDISABLERMRESTART='1';
    DefaultUIFont='NormalFont'
}.GetEnumerator() | ForEach-Object { Row Property @($_.Key, $_.Value) }
Row Directory @('TARGETDIR', $null, 'SourceDir')
Row Directory @('LocalAppDataFolder', 'TARGETDIR', '.')
Row Directory @('ProgramsDir', 'LocalAppDataFolder', 'Programs')
Row Directory @('INSTALLDIR', 'ProgramsDir', 'LiteCADViewer')
Row Directory @('DesktopFolder', 'TARGETDIR', '.')
Row Directory @('ProgramMenuFolder', 'TARGETDIR', '.')
Row Feature @('Viewer', $null, 'LiteCADViewer', 'Read-only CAD viewer', 1, 1, 'INSTALLDIR', 0)
$dirs = @{ '' = 'INSTALLDIR' }
$ddf = [Collections.Generic.List[string]]::new()
@('.OPTION EXPLICIT', '.Set Cabinet=on', '.Set Compress=on', '.Set CompressionType=LZX', '.Set MaxDiskSize=0', '.Set CabinetNameTemplate=viewer.cab', ".Set DiskDirectoryTemplate=$stage") | ForEach-Object { $ddf.Add($_) }
$sequence = 0
Get-ChildItem -LiteralPath $package -Recurse -File | Sort-Object FullName | ForEach-Object {
    $relative = [IO.Path]::GetRelativePath($package, $_.FullName)
    $parent = [IO.Path]::GetDirectoryName($relative)
    $walk = ''
    $directory = 'INSTALLDIR'
    if ($parent) {
        foreach ($part in $parent.Split([IO.Path]::DirectorySeparatorChar)) {
            $next = if ($walk) { Join-Path $walk $part } else { $part }
            if (!$dirs.ContainsKey($next)) { $key = 'D' + $dirs.Count; Row Directory @($key, $directory, $part); $dirs[$next] = $key }
            $walk = $next; $directory = $dirs[$walk]
        }
    }
    $sequence++
    $id = 'F' + $sequence
    $component = 'C' + $sequence
    Row Component @($component, ('{' + [guid]::NewGuid().ToString().ToUpperInvariant() + '}'), $directory, 256, $null, $id)
    Row FeatureComponents @('Viewer', $component)
    $versionValue = if ($relative -eq 'LiteCADViewer.exe') { "$Version.0" } else { $null }
    Row File @($id, $component, $_.Name, [int]$_.Length, $versionValue, $null, 16384, $sequence)
    $ddf.Add(('"' + $_.FullName + '" ' + $id))
}
Row Media @(1, $sequence, $null, '#viewer.cab', $null, $null)
$ddfPath = Join-Path $stage 'viewer.ddf'
$ddf | Set-Content -LiteralPath $ddfPath -Encoding ascii
& makecab.exe /F $ddfPath *> (Join-Path $stage 'cabinet.log')
if ($LASTEXITCODE -ne 0) { throw "Cabinet build failed: $stage" }
Stream '_Streams' 'viewer.cab' (Join-Path $stage 'viewer.cab')
Stream 'Icon' 'viewer.ico' (Join-Path $package 'assets\viewer-icon\viewer.ico')
Row Component @('Integration', '{1B92C03D-7A30-4353-8A09-380CC272AA98}', 'INSTALLDIR', 260, $null, 'InstalledVersion')
Row FeatureComponents @('Viewer','Integration')
Row Registry @('InstalledVersion',1,'Software\LiteCADViewer','InstalledVersion',$Version,'Integration')
Row RemoveRegistry @('LegacyUninstall',1,'Software\Microsoft\Windows\CurrentVersion\Uninstall\LiteCADViewer','-','Integration')
Row Registry @('ApplicationName',1,'Software\Classes\Applications\LiteCADViewer.exe','FriendlyAppName','LiteCADViewer','Integration')
Row Registry @('OpenCommand',1,'Software\Classes\Applications\LiteCADViewer.exe\shell\open\command',$null,'"[INSTALLDIR]LiteCADViewer.exe" "%1"','Integration')
Row Registry @('DrawingTitle',1,'Software\Classes\LiteCADViewer.Drawing',$null,'CAD drawing (LiteCADViewer)','Integration')
Row Registry @('DrawingCommand',1,'Software\Classes\LiteCADViewer.Drawing\shell\open\command',$null,'"[INSTALLDIR]LiteCADViewer.exe" "%1"','Integration')
Row Registry @('DrawingIcon',1,'Software\Classes\LiteCADViewer.Drawing\DefaultIcon',$null,'"[INSTALLDIR]assets\viewer-icon\viewer.ico",0','Integration')
foreach ($extension in @('dwg','dxf','dwt')) {
    Row Registry @(('Type_'+$extension),1,'Software\Classes\Applications\LiteCADViewer.exe\SupportedTypes',".$extension",'','Integration')
    Row Registry @(('With_'+$extension),1,"Software\Classes\.$extension\OpenWithProgids",'LiteCADViewer.Drawing','','Integration')
}
Row Component @('Shortcuts','{F7397312-2F30-4E21-90ED-A9CB52AE51AC}','INSTALLDIR',260,'CREATE_SHORTCUTS="1"','ShortcutVersion')
Row FeatureComponents @('Viewer','Shortcuts')
Row Registry @('ShortcutVersion',1,'Software\LiteCADViewer','ShortcutVersion',$Version,'Shortcuts')
foreach ($pair in @(@('DesktopShortcut','DesktopFolder'),@('StartMenuShortcut','ProgramMenuFolder'))) {
    Row Shortcut @($pair[0],$pair[1],'LiteCADViewer','Shortcuts','[INSTALLDIR]LiteCADViewer.exe',$null,'LiteCADViewer - read-only CAD viewer',$null,'viewer.ico',0,1,'INSTALLDIR')
}
Row Upgrade @($upgradeCode, $null, $Version, $null, 1, $null, 'PREVIOUSVERSIONS')
foreach ($pair in @(@('FindRelatedProducts',25),@('LaunchConditions',100),@('CostInitialize',800),@('FileCost',900),@('CostFinalize',1000),@('InstallValidate',1400),@('InstallInitialize',1500),@('RemoveExistingProducts',1510),@('ProcessComponents',1600),@('UnpublishFeatures',1800),@('RemoveShortcuts',3200),@('RemoveRegistryValues',3300),@('RemoveFiles',3500),@('InstallFiles',4000),@('CreateShortcuts',4500),@('WriteRegistryValues',5000),@('RegisterUser',6000),@('RegisterProduct',6100),@('PublishFeatures',6300),@('PublishProduct',6400),@('InstallFinalize',6600))) {
    Row InstallExecuteSequence @($pair[0], $null, $pair[1])
}
Sql 'CREATE TABLE `TextStyle` (`TextStyle` CHAR(72) NOT NULL, `FaceName` CHAR(32) NOT NULL LOCALIZABLE, `Size` SHORT NOT NULL, `Color` LONG, `StyleBits` SHORT PRIMARY KEY `TextStyle`)'
Row TextStyle @('NormalFont','Segoe UI',10,0,0)
Sql 'CREATE TABLE `Dialog` (`Dialog` CHAR(72) NOT NULL, `HCentering` SHORT NOT NULL, `VCentering` SHORT NOT NULL, `Width` SHORT NOT NULL, `Height` SHORT NOT NULL, `Attributes` LONG NOT NULL, `Title` CHAR(128) LOCALIZABLE, `Control_First` CHAR(50), `Control_Default` CHAR(50), `Control_Cancel` CHAR(50) PRIMARY KEY `Dialog`)'
Sql 'CREATE TABLE `Control` (`Dialog_` CHAR(72) NOT NULL, `Control` CHAR(50) NOT NULL, `Type` CHAR(20) NOT NULL, `X` SHORT NOT NULL, `Y` SHORT NOT NULL, `Width` SHORT NOT NULL, `Height` SHORT NOT NULL, `Attributes` LONG, `Property` CHAR(50), `Text` CHAR(0) LOCALIZABLE, `Control_Next` CHAR(50), `Help` CHAR(50) LOCALIZABLE PRIMARY KEY `Dialog_`, `Control`)'
Sql 'CREATE TABLE `ControlEvent` (`Dialog_` CHAR(72) NOT NULL, `Control_` CHAR(50) NOT NULL, `Event` CHAR(50) NOT NULL, `Argument` CHAR(255) NOT NULL, `Condition` CHAR(255), `Ordering` SHORT PRIMARY KEY `Dialog_`, `Control_`, `Event`, `Argument`, `Condition`)'
Row Dialog @('Welcome',50,50,370,210,3,'LiteCADViewer Setup','Install','Install','Cancel')
Row Control @('Welcome','Title','Text',20,18,330,25,3,$null,"Install LiteCADViewer $Version",$null,$null)
Row Control @('Welcome','Description','Text',20,55,330,60,3,$null,'A lightweight, read-only CAD viewer. Installs for your Windows account. Creates desktop and Start menu shortcuts. Drawings are not modified.',$null,$null)
Row Control @('Welcome','Destination','Text',20,120,330,35,3,$null,'Folder: [INSTALLDIR]',$null,$null)
Row Control @('Welcome','Install','PushButton',190,175,70,22,3,$null,'Install','Cancel',$null)
Row Control @('Welcome','Cancel','PushButton',275,175,70,22,3,$null,'Cancel','Install',$null)
Row ControlEvent @('Welcome','Install','EndDialog','Return','1',1)
Row ControlEvent @('Welcome','Cancel','EndDialog','Exit','1',1)
foreach ($pair in @(@('FindRelatedProducts',25),@('CostInitialize',800),@('FileCost',900),@('CostFinalize',1000),@('Welcome',1200),@('ExecuteAction',1300))) {
    Row InstallUISequence @($pair[0], $(if ($pair[0] -eq 'Welcome') { 'NOT Installed' } else { $null }), $pair[1])
}
$summary = Get-Com $db SummaryInformation @(20)
Set-Com $summary Property @(1,1252)
Set-Com $summary Property @(2,'LiteCADViewer Installer')
Set-Com $summary Property @(3,'Read-only CAD viewer')
Set-Com $summary Property @(4,'Dennis-pan')
Set-Com $summary Property @(7,'x64;1033')
Set-Com $summary Property @(9,('{' + [guid]::NewGuid().ToString().ToUpperInvariant() + '}'))
Set-Com $summary Property @(14,200)
Set-Com $summary Property @(15,10)
Invoke-Com $summary Persist @() | Out-Null
Invoke-Com $db Commit @() | Out-Null
[Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary) | Out-Null
[Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) | Out-Null
[GC]::Collect(); [GC]::WaitForPendingFinalizers()
Copy-Item -LiteralPath $buildMsi -Destination $output -Force
Write-Output "Installer: $output"
Write-Output "ProductCode: $productCode"
Write-Output "Build evidence: $stage"
