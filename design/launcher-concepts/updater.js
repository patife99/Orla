'use strict';
/**
 * Portable Windows updater. The Steam executable path stays unchanged.
 * Disabled until manifestUrl, releaseBaseUrl and an Ed25519 publicKey PEM are
 * explicitly configured. It never publishes releases or downloads arbitrary
 * URLs. Integration: check() -> download() -> armForExit() while idle -> quit.
 *
 * Envelope JSON: {payload: base64(UTF-8 JSON below), signature: base64(64 bytes)}
 * Sign the EXACT payload bytes with Ed25519 (no pre-hash/canonicalization).
 * Payload schema:
 * {schema:1, product:"Orla", channel:"stable", platform:"win32-x64",
 *  version:"0.2.6", publishedAt:"...ISO...", expiresAt:"...ISO...",
 *  artifact:{url:"https://trusted.example/releases/Orla-0.2.6.zip",
 *            size:123, sha256:"64 lowercase hex", unpackedSize:456}}
 * The ZIP contains the CONTENTS of win-unpacked, not a wrapper directory.
 * It MUST contain OrlaLauncher.exe, resources/app.asar, resources/native/Orla.exe.
 * Orla-data and .orla-updates are forbidden inside a release. Existing Orla-data
 * is preserved during application; external user data is never moved.
 *
 * Static PowerShell helpers use .NET ZipArchive; no shell-built file commands.
 * Every ZIP entry is validated before extraction. Updates are staged on the
 * same volume, independently hashed, then applied after all install processes
 * exit. No process is force-killed. Rename failures roll back; old packages
 * remain as backups. A power loss between directory renames may require rerun
 * of the retained helper with -Recover. This is not an NSIS installer.
 */
const fs=require('node:fs'),fsp=fs.promises,path=require('node:path'),crypto=require('node:crypto');
const {spawn}=require('node:child_process');
const MAX_ZIP=1536*1024*1024,MAX_UNPACKED=3*1024*1024*1024;
function fail(code){throw Object.assign(Error(code),{code});}
function versionParts(value){if(typeof value!=='string'||!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(value))fail('invalid_version');const parts=value.split('.').map(Number);if(parts.some(n=>!Number.isSafeInteger(n)))fail('invalid_version');return parts;}
function compareVersions(a,b){const x=versionParts(a),y=versionParts(b);for(let i=0;i<3;i++)if(x[i]!==y[i])return x[i]<y[i]?-1:1;return 0;}
function trustedUrl(value,base){let u,b;try{u=new URL(value);b=new URL(base);}catch{fail('invalid_release_url');}if(u.protocol!=='https:'||b.protocol!=='https:'||u.username||u.password||b.username||b.password||u.hash||b.hash||b.search||u.port||b.port)fail('invalid_release_url');const prefix=b.pathname.replace(/\/$/,'')+'/';if(u.origin!==b.origin||!(u.pathname===prefix.slice(0,-1)||u.pathname.startsWith(prefix)))fail('untrusted_release_url');if(/%2f|%5c|%2e|%25/i.test(u.pathname))fail('ambiguous_release_url');return u.href;}
function decodeBase64(text){if(typeof text!=='string'||!text||! /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(text))fail('invalid_signature_encoding');return Buffer.from(text,'base64');}
function verifyManifest(envelope,{publicKey,artifactBaseUrl,releaseBaseUrl,channel='stable',currentVersion,highestVersion=currentVersion,now=Date.now()}){
  let key;try{key=crypto.createPublicKey(publicKey);}catch{fail('invalid_update_public_key');}
  if(key.asymmetricKeyType!=='ed25519')fail('invalid_update_public_key');
  const payload=decodeBase64(envelope?.payload),signature=decodeBase64(envelope?.signature);
  if(payload.length>32768||signature.length!==64||!crypto.verify(null,payload,key,signature))fail('invalid_manifest_signature');
  let m;try{m=JSON.parse(payload.toString('utf8'));}catch{fail('invalid_manifest');}
  if(m?.schema!==1||m.product!=='Orla'||m.channel!==channel||m.platform!=='win32-x64')fail('incompatible_manifest');
  versionParts(m.version);
  if(compareVersions(m.version,currentVersion)<=0)fail('not_newer');
  if(compareVersions(m.version,highestVersion)<0)fail('release_rollback');
  const published=Date.parse(m.publishedAt),expires=Date.parse(m.expiresAt);
  if(!Number.isFinite(published)||!Number.isFinite(expires)||published>now+300000||expires<=now||expires<=published||expires-published>90*86400000)fail('expired_manifest');
  const a=m.artifact;
  if(!a||!Number.isSafeInteger(a.size)||a.size<22||a.size>MAX_ZIP||!Number.isSafeInteger(a.unpackedSize)||a.unpackedSize<1||a.unpackedSize>MAX_UNPACKED||!/^[a-f0-9]{64}$/.test(a.sha256))fail('invalid_artifact');
  a.url=trustedUrl(a.url,artifactBaseUrl||releaseBaseUrl);
  return m;
}
function safeRelative(value){
  if(typeof value!=='string'||value.length>240||!value||/[\\:\0-\x1f<>"|?*]/.test(value)||value.startsWith('/'))fail('unsafe_archive_path');
  const parts=value.replace(/\/$/,'').split('/');
  if(parts.some(p=>!p||p==='.'||p==='..'||/[. ]$/.test(p)||/^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(p)))fail('unsafe_archive_path');
  if(/^(?:Orla-data|\.orla-updates)$/i.test(parts[0]))fail('archive_contains_user_data');
  return parts.join('/');
}
function isInside(parent,child){const relative=path.relative(parent,child);return !!relative&&!relative.startsWith('..'+path.sep)&&relative!=='..'&&!path.isAbsolute(relative);}
function assertPlainPath(value){
  let at=path.resolve(value);
  while(true){if(fs.existsSync(at)&&fs.lstatSync(at).isSymbolicLink())fail('unsafe_update_path');const parent=path.dirname(at);if(parent===at)break;at=parent;}
}
async function hashFile(file){const hash=crypto.createHash('sha256');for await(const chunk of fs.createReadStream(file))hash.update(chunk);return hash.digest('hex');}
function powershell(){return path.join(process.env.SystemRoot||'C:\\Windows','System32','WindowsPowerShell','v1.0','powershell.exe');}
async function runHelper(file,args,spawnImpl=spawn){
  return new Promise((resolve,reject)=>{const child=spawnImpl(powershell(),['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',file,...args],{windowsHide:true,stdio:['ignore','ignore','pipe']});let error='';child.stderr?.on('data',b=>{if(error.length<4000)error+=b;});child.once('error',()=>reject(Error('update_helper_unavailable')));child.once('exit',code=>code===0?resolve():reject(Object.assign(Error('update_helper_failed'),{code:'update_helper_failed',detail:error.slice(0,4000)})));});
}

// PowerShell reads all variable data from parameters/JSON; it never evaluates
// release metadata as code. Literal paths and .NET File APIs handle all moves.
const EXTRACT_SCRIPT=String.raw`param([string]$Archive,[string]$Destination,[string]$ExpectedHash,[long]$ExpectedSize,[string]$Metadata)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
function AssertPlain([string]$p) { while($p) { if(Test-Path -LiteralPath $p){if((Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'reparse_path'}};$next=[IO.Path]::GetDirectoryName($p);if($next -eq $p){break};$p=$next } }
function FileHash([string]$p){$hash=[Security.Cryptography.SHA256]::Create();$source=[IO.File]::OpenRead($p);try{return ([BitConverter]::ToString($hash.ComputeHash($source))).Replace('-','').ToLowerInvariant()}finally{$source.Dispose();$hash.Dispose()}}
function SafeName([string]$name) {
 if(!$name -or $name.Length -gt 240 -or $name.StartsWith('/') -or $name -match '[\\:\x00-\x1f<>"|?*]'){throw 'unsafe_archive_path'}
 $parts=$name.TrimEnd('/').Split('/')
 foreach($part in $parts){if(!$part -or $part -eq '.' -or $part -eq '..' -or $part -match '[. ]$' -or $part -match '^(?i:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)'){throw 'unsafe_archive_path'}}
 if($parts[0] -match '^(?i:Orla-data|\.orla-updates)$'){throw 'archive_contains_user_data'}
 return ($parts -join '/')
}
AssertPlain $Archive;AssertPlain $Destination
if(Test-Path -LiteralPath $Destination){throw 'stage_already_exists'}
$stream=[IO.File]::Open($Archive,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
$zip=$null
try {
 $sha=[Security.Cryptography.SHA256]::Create();try{$actual=([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-','').ToLowerInvariant()}finally{$sha.Dispose()}
 if($actual -cne $ExpectedHash){throw 'archive_hash_mismatch'};$stream.Position=0
 $zip=New-Object IO.Compression.ZipArchive($stream,[IO.Compression.ZipArchiveMode]::Read,$true)
 if($zip.Entries.Count -lt 3 -or $zip.Entries.Count -gt 10000){throw 'archive_entry_limit'}
 $seen=New-Object 'Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
 $items=New-Object Collections.ArrayList;$declared=0L
 foreach($entry in $zip.Entries){
  $name=SafeName $entry.FullName;if(!$seen.Add($name)){throw 'duplicate_archive_path'}
  $mode=($entry.ExternalAttributes -shr 16) -band 61440
  if(($mode -ne 0 -and $mode -ne 32768 -and $mode -ne 16384) -or ($entry.ExternalAttributes -band 1024)){throw 'archive_link_or_special_file'}
  $directory=$entry.FullName.EndsWith('/')
  if($entry.Length -lt 0 -or $entry.Length -gt 1610612736 -or ($directory -and $entry.Length -ne 0)){throw 'archive_size_limit'}
  $declared+=$entry.Length;if($declared -gt $ExpectedSize){throw 'archive_size_mismatch'}
  [void]$items.Add(@{entry=$entry;name=$name;directory=$directory})
 }
 if($declared -ne $ExpectedSize){throw 'archive_size_mismatch'}
 foreach($required in @('OrlaLauncher.exe','resources/app.asar','resources/native/Orla.exe')){if(!$seen.Contains($required)){throw 'incomplete_package'}}
 [void][IO.Directory]::CreateDirectory($Destination)
 $records=New-Object Collections.ArrayList;$written=0L;$buffer=New-Object byte[] 81920
 foreach($item in $items){
  $target=[IO.Path]::GetFullPath([IO.Path]::Combine($Destination,$item.name.Replace('/','\')))
  if(!$target.StartsWith($Destination.TrimEnd('\')+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'unsafe_archive_target'}
  if($item.directory){[void][IO.Directory]::CreateDirectory($target);continue}
  [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
  $input=$item.entry.Open();$output=[IO.File]::Open($target,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None);$count=0L
  try{while(($n=$input.Read($buffer,0,$buffer.Length)) -gt 0){$count+=$n;$written+=$n;if($count -gt $item.entry.Length -or $written -gt $ExpectedSize){throw 'archive_expansion_limit'};$output.Write($buffer,0,$n)};$output.Flush($true)}finally{$input.Dispose();$output.Dispose()}
  if($count -ne $item.entry.Length){throw 'archive_entry_size_mismatch'}
  [void]$records.Add(@{path=$item.name;size=$count;sha256=(FileHash $target)})
 }
 if($written -ne $ExpectedSize){throw 'archive_size_mismatch'}
 foreach($required in @('OrlaLauncher.exe','resources/app.asar','resources/native/Orla.exe')){if(!(Test-Path -LiteralPath ([IO.Path]::Combine($Destination,$required)) -PathType Leaf)){throw 'incomplete_package'}}
 [IO.File]::WriteAllText($Metadata,(@($records)|ConvertTo-Json -Depth 4 -Compress),(New-Object Text.UTF8Encoding($false)))
} finally {if($zip){$zip.Dispose()};$stream.Dispose()}
`;

const APPLY_SCRIPT=String.raw`param([string]$Plan,[switch]$Recover)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Management
$planData=Get-Content -LiteralPath $Plan -Raw | ConvertFrom-Json
$install=[IO.Path]::GetFullPath($planData.install);$stage=[IO.Path]::GetFullPath($planData.stage);$backup=[IO.Path]::GetFullPath($planData.backup);$failed=[IO.Path]::GetFullPath($planData.failed)
$oldMoved=$false;$newMoved=$false;$dataMoved=$false;$canWriteStatus=$false
function AssertPlain([string]$p){while($p){if(Test-Path -LiteralPath $p){if((Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'reparse_path'}};$next=[IO.Path]::GetDirectoryName($p);if($next -eq $p){break};$p=$next}}
function FileHash([string]$p){$hash=[Security.Cryptography.SHA256]::Create();$source=[IO.File]::OpenRead($p);try{return ([BitConverter]::ToString($hash.ComputeHash($source))).Replace('-','').ToLowerInvariant()}finally{$source.Dispose();$hash.Dispose()}}
function WriteStatus([string]$status){if($canWriteStatus){[IO.File]::WriteAllText($planData.result,(@{status=$status;version=$planData.version;at=[DateTime]::UtcNow.ToString('o');error=$failureReason}|ConvertTo-Json -Compress),(New-Object Text.UTF8Encoding($false)))}}
try{
 $parent=[IO.Path]::GetDirectoryName($install);$root=[IO.Path]::Combine($parent,'.orla-updates');$stageParent=[IO.Path]::GetDirectoryName($stage)
 if(!$parent -or $install -eq [IO.Path]::GetPathRoot($install) -or [IO.Path]::GetDirectoryName($stageParent) -ne $root -or [IO.Path]::GetFileName($stageParent) -notmatch '^stage-[a-zA-Z0-9]+$' -or [IO.Path]::GetFileName($stage) -ne 'payload'){throw 'unsafe_update_layout'}
 $suffix=[IO.Path]::GetFileName($backup).Substring(([IO.Path]::GetFileName($install)+'.previous-').Length)
 if($suffix -notmatch '^[a-f0-9]{12}$' -or $backup -ne [IO.Path]::Combine($parent,([IO.Path]::GetFileName($install)+'.previous-'+$suffix)) -or $failed -ne [IO.Path]::Combine($root,('failed-'+$suffix))){throw 'unsafe_backup_layout'}
 if([IO.Path]::GetFullPath($Plan) -ne [IO.Path]::Combine($stageParent,'apply.json') -or [IO.Path]::GetFullPath($planData.result) -ne [IO.Path]::Combine($stageParent,'result.json')){throw 'unsafe_update_plan'}
 AssertPlain $planData.result;$canWriteStatus=$true
 foreach($p in @($install,$stage,$backup,$failed)){AssertPlain $p}
 if([IO.Path]::GetPathRoot($install) -ne [IO.Path]::GetPathRoot($stage)){throw 'cross_volume_update'}
 if($Recover){if(!(Test-Path -LiteralPath $install) -and (Test-Path -LiteralPath $backup)){[IO.Directory]::Move($backup,$install);WriteStatus 'recovered';exit 0};throw 'recovery_not_needed'}
 WriteStatus 'waiting_for_exit'
 $deadline=[DateTime]::UtcNow.AddSeconds(180)
 do{
  $parentRunning=$false;try{$parentProcess=[Diagnostics.Process]::GetProcessById($planData.parentPid);$parentRunning=!$parentProcess.HasExited;$parentProcess.Dispose()}catch [ArgumentException]{}
  $running=$false;$query=New-Object Management.ManagementObjectSearcher("SELECT ExecutablePath FROM Win32_Process WHERE Name='OrlaLauncher.exe' OR Name='Orla.exe'")
  try{$processes=$query.Get();try{foreach($candidate in $processes){if(!$candidate.ExecutablePath -or $candidate.ExecutablePath.StartsWith($install.TrimEnd('\')+'\',[StringComparison]::OrdinalIgnoreCase)){$running=$true}}}finally{$processes.Dispose()}}finally{$query.Dispose()}
  if(!$parentRunning -and !$running){break}
  if([DateTime]::UtcNow -ge $deadline){throw 'update_wait_timeout'}
  Start-Sleep -Milliseconds 500
 }while($true)
 foreach($p in @($install,$stage,$backup,$failed)){AssertPlain $p}
 if((Test-Path -LiteralPath $backup) -or (Test-Path -LiteralPath $failed)){throw 'backup_already_exists'}
 $expected=New-Object 'Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
 foreach($file in $planData.files){
  if(!$file.path -or $file.path -match '[\\:\x00-\x1f<>"|?*]' -or $file.path.StartsWith('/')){throw 'unsafe_update_file'}
  $parts=$file.path.Split('/');foreach($part in $parts){if(!$part -or $part -eq '.' -or $part -eq '..' -or $part -match '[. ]$' -or $part -match '^(?i:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)'){throw 'unsafe_update_file'}}
  if($parts[0] -match '^(?i:Orla-data|\.orla-updates)$'){throw 'archive_contains_user_data'}
  $full=[IO.Path]::GetFullPath([IO.Path]::Combine($stage,$file.path))
  if(!$full.StartsWith($stage.TrimEnd('\')+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'unsafe_update_file'}
  AssertPlain $full;if(!$expected.Add($full)){throw 'duplicate_stage_file'}
  if(!(Test-Path -LiteralPath $full -PathType Leaf) -or (Get-Item -LiteralPath $full).Length -ne $file.size -or (FileHash $full) -cne $file.sha256){throw 'stage_hash_mismatch'}
 }
 foreach($required in @('OrlaLauncher.exe','resources/app.asar','resources/native/Orla.exe')){if(!$expected.Contains([IO.Path]::GetFullPath([IO.Path]::Combine($stage,$required)))){throw 'incomplete_package'}}
 foreach($item in Get-ChildItem -LiteralPath $stage -Recurse -Force){if($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'stage_reparse_point'};if(!$item.PSIsContainer -and !$expected.Contains($item.FullName)){throw 'unexpected_stage_file'}}
 $userSource=[IO.Path]::Combine($install,'Orla-data');$userBackup=[IO.Path]::Combine($backup,'Orla-data');$userTarget=[IO.Path]::Combine($install,'Orla-data')
 if(Test-Path -LiteralPath $userSource){AssertPlain $userSource}
 [IO.Directory]::Move($install,$backup);$oldMoved=$true
 [IO.Directory]::Move($stage,$install);$newMoved=$true
 if(Test-Path -LiteralPath $userBackup){[IO.Directory]::Move($userBackup,$userTarget);$dataMoved=$true}
 WriteStatus 'installed'
}catch{
 $failureReason=$_.Exception.Message
 try{
  if($dataMoved){[IO.Directory]::Move([IO.Path]::Combine($install,'Orla-data'),[IO.Path]::Combine($backup,'Orla-data'))}
  if($newMoved -and (Test-Path -LiteralPath $install)){[IO.Directory]::Move($install,$failed)}
  if($oldMoved -and !(Test-Path -LiteralPath $install)){[IO.Directory]::Move($backup,$install)}
  WriteStatus 'failed_rolled_back'
 }catch{try{WriteStatus 'recovery_required'}catch{}}
 exit 1
}
`;

function createUpdater({currentVersion,installDir,userDataDir,manifestUrl,releaseBaseUrl,artifactBaseUrl,publicKey,channel='stable',isBusy=async()=>false,fetchImpl=fetch,spawnImpl=spawn}={}){
  versionParts(currentVersion);
  const configured=!!(manifestUrl&&releaseBaseUrl&&publicKey);
  // A package kept under its own base may be served through a redirect: the signed size and hash still decide.
  const artifactBase=artifactBaseUrl||releaseBaseUrl,packageRedirect=artifactBase===releaseBaseUrl?'error':'follow';
  let manifest=null,envelope=null,stage=null,busy=false,armed=false;
  const state={configured,state:configured?'idle':'not_configured',currentVersion,availableVersion:null,downloadedBytes:0,totalBytes:0,error:null};
  const install=path.resolve(installDir||'.'),root=path.join(path.dirname(install),'.orla-updates');
  if(configured){trustedUrl(manifestUrl,releaseBaseUrl);trustedUrl(artifactBase,artifactBase);if(!path.isAbsolute(installDir)||path.parse(install).root===install||isInside(install,root))fail('unsafe_install_directory');assertPlainPath(install);if(userDataDir&&path.resolve(userDataDir)===install)fail('user_data_overlaps_install');}
  const status=()=>({...state});
  async function task(fn){if(!configured)return status();if(busy||armed)fail('update_busy');busy=true;state.error=null;try{return await fn();}catch(error){state.state=error.code==='game_session_active'?'staged':'error';state.error=error.code||error.message||'update_failed';throw error;}finally{busy=false;}}
  async function fetchChecked(url,maximum,base=releaseBaseUrl,redirect='error'){const r=await fetchImpl(trustedUrl(url,base),{redirect,signal:AbortSignal.timeout(120000)});if(redirect==='follow'&&r.url){let landed;try{landed=new URL(r.url);}catch{fail('invalid_release_url');}if(landed.protocol!=='https:')fail('invalid_release_url');}if(!r.ok)fail('update_http_failed');const length=Number(r.headers.get('content-length'));if(Number.isFinite(length)&&length>maximum)fail('update_download_too_large');return r;}
  async function check(){return task(async()=>{
    if(state.state==='staged')return status();
    manifest=null;envelope=null;stage=null;state.availableVersion=null;state.totalBytes=0;state.downloadedBytes=0;
    state.state='checking';const response=await fetchChecked(manifestUrl,65536);let data=Buffer.alloc(0);for await(const chunk of response.body){data=Buffer.concat([data,Buffer.from(chunk)]);if(data.length>65536)fail('manifest_too_large');}
    let candidate;try{candidate=JSON.parse(data.toString('utf8'));}catch{fail('invalid_manifest');}
    let highestVersion=currentVersion;try{const saved=JSON.parse(await fsp.readFile(path.join(root,'highest-version.json'),'utf8'));if(compareVersions(saved.version,highestVersion)>0)highestVersion=saved.version;}catch{}
    let verified;try{verified=verifyManifest(candidate,{publicKey,artifactBaseUrl:artifactBase,releaseBaseUrl,channel,currentVersion,highestVersion});}catch(error){if(error.code==='not_newer'){state.state='up_to_date';state.availableVersion=null;return status();}throw error;}
    assertPlainPath(root);await fsp.mkdir(root,{recursive:true});const highestPath=path.join(root,'highest-version.json');const highestTemp=highestPath+'.'+crypto.randomBytes(6).toString('hex');await fsp.writeFile(highestTemp,JSON.stringify({version:verified.version}),{flag:'wx'});await fsp.rename(highestTemp,highestPath);
    envelope=candidate;manifest=verified;stage=null;state.state='available';state.availableVersion=manifest.version;state.totalBytes=manifest.artifact.size;state.downloadedBytes=0;return status();
  });}
  async function download(){return task(async()=>{
    if(state.state==='staged')return status();
    if(process.platform!=='win32')fail('updates_require_windows');if(!manifest)fail('check_updates_first');
    manifest=verifyManifest(envelope,{publicKey,artifactBaseUrl:artifactBase,releaseBaseUrl,channel,currentVersion});
    assertPlainPath(root);await fsp.mkdir(root,{recursive:true});stage=await fsp.mkdtemp(path.join(root,'stage-'));const archive=path.join(stage,'package.zip');
    state.state='downloading';const response=await fetchChecked(manifest.artifact.url,manifest.artifact.size,artifactBase,packageRedirect);const hash=crypto.createHash('sha256');const handle=await fsp.open(archive,'wx');let written=0;
    try{for await(const bytes of response.body){const chunk=Buffer.from(bytes);written+=chunk.length;if(written>manifest.artifact.size)fail('artifact_size_mismatch');hash.update(chunk);await handle.writeFile(chunk);state.downloadedBytes=written;}await handle.sync();}finally{await handle.close();}
    if(written!==manifest.artifact.size||hash.digest('hex')!==manifest.artifact.sha256)fail('artifact_hash_mismatch');
    state.state='verifying';const extractor=path.join(stage,'extract.ps1');await fsp.writeFile(extractor,EXTRACT_SCRIPT,{flag:'wx'});
    await runHelper(extractor,['-Archive',archive,'-Destination',path.join(stage,'payload'),'-ExpectedHash',manifest.artifact.sha256,'-ExpectedSize',String(manifest.artifact.unpackedSize),'-Metadata',path.join(stage,'files.json')],spawnImpl);
    const files=JSON.parse(await fsp.readFile(path.join(stage,'files.json'),'utf8'));if(!Array.isArray(files)||!files.length)fail('invalid_stage_metadata');for(const file of files)safeRelative(file.path);
    state.state='staged';return status();
  });}
  async function armForExit({parentPid=process.pid}={}){return task(async()=>{
    if(process.platform!=='win32')fail('updates_require_windows');if(state.state!=='staged'||!stage||!manifest)fail('update_not_staged');if(await isBusy())fail('game_session_active');if(!Number.isSafeInteger(parentPid)||parentPid<1)fail('invalid_parent_pid');
    verifyManifest(envelope,{publicKey,artifactBaseUrl:artifactBase,releaseBaseUrl,channel,currentVersion});assertPlainPath(install);assertPlainPath(stage);
    if(userDataDir&&isInside(install,path.resolve(userDataDir))&&!isInside(path.join(install,'Orla-data'),path.resolve(userDataDir))&&path.resolve(userDataDir)!==path.join(install,'Orla-data'))fail('unsupported_user_data_location');
    const files=JSON.parse(await fsp.readFile(path.join(stage,'files.json'),'utf8'));
    for(const file of files){safeRelative(file.path);const target=path.join(stage,'payload',file.path);assertPlainPath(target);if((await fsp.stat(target)).size!==file.size||await hashFile(target)!==file.sha256)fail('stage_hash_mismatch');}
    const suffix=crypto.randomBytes(6).toString('hex');const plan={install,stage:path.join(stage,'payload'),backup:path.join(path.dirname(install),path.basename(install)+'.previous-'+suffix),failed:path.join(root,'failed-'+suffix),parentPid,version:manifest.version,result:path.join(stage,'result.json'),files};
    const planPath=path.join(stage,'apply.json'),script=path.join(stage,'apply.ps1');await fsp.writeFile(planPath,JSON.stringify(plan,null,2),{flag:'wx'});await fsp.writeFile(script,APPLY_SCRIPT,{flag:'wx'});
    const child=spawnImpl(powershell(),['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',script,'-Plan',planPath],{detached:true,windowsHide:true,stdio:'ignore'});
    await new Promise((resolve,reject)=>{child.once('spawn',resolve);child.once('error',()=>reject(Error('update_helper_unavailable')));});child.unref();armed=true;state.state='waiting_for_exit';return status();
  });}
  return {status,check,download,armForExit};
}
module.exports={createUpdater,verifyManifest,compareVersions,safeRelative,trustedUrl,EXTRACT_SCRIPT,APPLY_SCRIPT};
