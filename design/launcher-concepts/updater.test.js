'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),crypto=require('node:crypto');
const {spawnSync,spawn}=require('node:child_process');
const {EventEmitter}=require('node:events');
const {createUpdater,verifyManifest,compareVersions,safeRelative,trustedUrl,EXTRACT_SCRIPT,APPLY_SCRIPT}=require('./updater');
const {publicKey,privateKey}=crypto.generateKeyPairSync('ed25519');
const publicPem=publicKey.export({type:'spki',format:'pem'});
const releaseBaseUrl='https://releases.example.test/orla/';
const now=Date.now();
const hash=data=>crypto.createHash('sha256').update(data).digest('hex');
const signed=payload=>{const data=Buffer.from(JSON.stringify(payload));return{payload:data.toString('base64'),signature:crypto.sign(null,data,privateKey).toString('base64')};};
function manifest(overrides={}){return{schema:1,product:'Orla',channel:'stable',platform:'win32-x64',version:'0.2.6',publishedAt:new Date(now-60000).toISOString(),expiresAt:new Date(now+86400000).toISOString(),artifact:{url:releaseBaseUrl+'Orla-0.2.6.zip',size:100,sha256:'a'.repeat(64),unpackedSize:200},...overrides};}
const options={publicKey:publicPem,releaseBaseUrl,currentVersion:'0.2.5',now};
function rejectsCode(fn,code){assert.throws(fn,error=>error.code===code);}
function temp(){return fs.mkdtempSync(path.join(os.tmpdir(),'orla-updater-test-'));}
// Fixtures stay isolated under the OS temporary directory. Nothing in a real
// Orla installation is opened, executed, deleted or renamed by these tests.
function write(file,data){fs.mkdirSync(path.dirname(file),{recursive:true});fs.writeFileSync(file,data);}
const executableEntries=[['OrlaLauncher.exe','launcher'],['resources/app.asar','asar'],['resources/native/Orla.exe','native']];
function crc32(bytes){let c=0xffffffff;for(const byte of bytes){c^=byte;for(let i=0;i<8;i++)c=(c>>>1)^((c&1)?0xedb88320:0);}return(c^0xffffffff)>>>0;}
function zip(entries){
  const locals=[],centrals=[];let offset=0;
  for(const [name,text,attributes=0]of entries){const n=Buffer.from(name),b=Buffer.from(text),crc=crc32(b),local=Buffer.alloc(30),central=Buffer.alloc(46);local.writeUInt32LE(0x04034b50);local.writeUInt16LE(20,4);local.writeUInt32LE(crc,14);local.writeUInt32LE(b.length,18);local.writeUInt32LE(b.length,22);local.writeUInt16LE(n.length,26);
    central.writeUInt32LE(0x02014b50);central.writeUInt16LE(0x0314,4);central.writeUInt16LE(20,6);central.writeUInt32LE(crc,16);central.writeUInt32LE(b.length,20);central.writeUInt32LE(b.length,24);central.writeUInt16LE(n.length,28);central.writeUInt32LE(attributes>>>0,38);central.writeUInt32LE(offset,42);locals.push(local,n,b);centrals.push(central,n);offset+=30+n.length+b.length;
  }
  const directory=Buffer.concat(centrals),end=Buffer.alloc(22);end.writeUInt32LE(0x06054b50);end.writeUInt16LE(entries.length,8);end.writeUInt16LE(entries.length,10);end.writeUInt32LE(directory.length,12);end.writeUInt32LE(offset,16);return Buffer.concat([...locals,directory,end]);
}
const windows={skip:process.platform!=='win32'};
function powershell(script,args){return spawnSync(path.join(process.env.SystemRoot||'C:\\Windows','System32','WindowsPowerShell','v1.0','powershell.exe'),['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',script,...args],{windowsHide:true,encoding:'utf8',timeout:30000,maxBuffer:16384});}
function extract(entries,{expectedSize,expectedHash}={}){const root=temp(),archive=path.join(root,'package.zip'),destination=path.join(root,'payload'),metadata=path.join(root,'files.json'),script=path.join(root,'extract.ps1'),bytes=zip(entries);write(archive,bytes);write(script,EXTRACT_SCRIPT);const result=powershell(script,['-Archive',archive,'-Destination',destination,'-ExpectedHash',expectedHash||hash(bytes),'-ExpectedSize',String(expectedSize??entries.reduce((n,e)=>n+Buffer.byteLength(e[1]),0)),'-Metadata',metadata]);return{...result,root,destination,metadata};}
function applyFixture(){
  const root=temp(),install=path.join(root,'win-unpacked'),stageParent=path.join(root,'.orla-updates','stage-fixture'),stage=path.join(stageParent,'payload'),files=[];
  write(path.join(install,'OrlaLauncher.exe'),'old-launcher');write(path.join(install,'Orla-data','saves','manual.dat'),'user-save');
  for(const [name,data]of executableEntries){write(path.join(stage,name),data);files.push({path:name,size:Buffer.byteLength(data),sha256:hash(data)});}
  const plan={install,stage,backup:install+'.previous-aabbccddeeff',failed:path.join(root,'.orla-updates','failed-aabbccddeeff'),parentPid:2147483646,version:'0.2.6',result:path.join(stageParent,'result.json'),files};
  const planPath=path.join(stageParent,'apply.json'),script=path.join(stageParent,'apply.ps1');write(script,APPLY_SCRIPT);
  return{root,plan,planPath,script,run(){write(planPath,JSON.stringify(plan));return powershell(script,['-Plan',planPath]);},recover(){return powershell(script,['-Plan',planPath,'-Recover']);}};
}

test('Ed25519 signs exact payload bytes and rejects forged or changed payloads',()=>{
  const envelope=signed(manifest());assert.equal(verifyManifest(envelope,options).version,'0.2.6');
  const changed={...envelope,payload:Buffer.from(JSON.stringify(manifest({version:'9.0.0'}))).toString('base64')};rejectsCode(()=>verifyManifest(changed,options),'invalid_manifest_signature');
  const other=crypto.generateKeyPairSync('ed25519').publicKey.export({type:'spki',format:'pem'});rejectsCode(()=>verifyManifest(envelope,{...options,publicKey:other}),'invalid_manifest_signature');
  rejectsCode(()=>verifyManifest({...envelope,signature:'not-base64'},options),'invalid_signature_encoding');
});
test('signed releases enforce version floor, identity, expiry and size limits',()=>{
  rejectsCode(()=>verifyManifest(signed(manifest({version:'0.2.5'})),options),'not_newer');
  rejectsCode(()=>verifyManifest(signed(manifest()),{...options,highestVersion:'0.2.7'}),'release_rollback');
  rejectsCode(()=>verifyManifest(signed(manifest({expiresAt:new Date(now-1).toISOString()})),options),'expired_manifest');
  rejectsCode(()=>verifyManifest(signed(manifest({platform:'linux-x64'})),options),'incompatible_manifest');
  rejectsCode(()=>verifyManifest(signed(manifest({artifact:{...manifest().artifact,size:2**40}})),options),'invalid_artifact');
  assert.equal(compareVersions('0.10.0','0.9.99'),1);rejectsCode(()=>compareVersions('0.2.6-beta','0.2.5'),'invalid_version');
});
test('release URL trust binds HTTPS origin and release directory',()=>{
  assert.equal(trustedUrl(releaseBaseUrl+'a.zip',releaseBaseUrl),releaseBaseUrl+'a.zip');
  for(const value of ['http://releases.example.test/orla/a.zip','https://evil.test/orla/a.zip','https://releases.example.test/orla-evil/a.zip','https://releases.example.test/orla/../a.zip','https://user@releases.example.test/orla/a.zip','https://releases.example.test/orla/%252e%252e/a.zip','https://releases.example.test/orla/a.zip#fragment'])assert.throws(()=>trustedUrl(value,releaseBaseUrl),undefined,value);
});
test('archive paths reject traversal, Windows aliases, ADS and user data',()=>{
  assert.equal(safeRelative('resources/native/Orla.exe'),'resources/native/Orla.exe');
  for(const name of ['../evil','/evil','C:/evil','resources\\evil','resources//evil','resources/foo.','AUX.txt','resources/file:stream','resources/../evil','resources/COM1.dat','resources/test\u0000','Orla-data/save.dat','.orla-updates/x'])assert.throws(()=>safeRelative(name),undefined,name);
});
test('unconfigured updater makes no network requests and reports no fake release',async()=>{
  const updater=createUpdater({currentVersion:'0.2.5',fetchImpl:()=>{throw Error('must not fetch');}});assert.equal((await updater.check()).state,'not_configured');assert.equal((await updater.download()).availableVersion,null);assert.equal((await updater.armForExit()).configured,false);
});
test('check persists the highest verified release and never downloads redirected metadata',async()=>{
  const root=temp();let candidate=manifest({version:'0.2.8'});let calls=0;
  const updater=createUpdater({...options,installDir:path.join(root,'win-unpacked'),manifestUrl:releaseBaseUrl+'stable.json',fetchImpl:async(url,opts)=>{assert.equal(opts.redirect,'error');calls++;return new Response(JSON.stringify(signed(candidate)));}});
  assert.equal((await updater.check()).availableVersion,'0.2.8');candidate=manifest({version:'0.2.7'});await assert.rejects(updater.check(),{code:'release_rollback'});assert.equal(updater.status().state,'error');assert.equal(calls,2);
  candidate=manifest({version:'0.2.5'});assert.equal((await updater.check()).state,'up_to_date');await assert.rejects(updater.download(),{code:process.platform==='win32'?'check_updates_first':'updates_require_windows'});
});
test('extractor accepts a complete package and hashes every staged file',windows,()=>{
  const result=extract(executableEntries);assert.equal(result.status,0,result.stderr);const files=JSON.parse(fs.readFileSync(result.metadata,'utf8'));assert.equal(files.length,3);for(const file of files)assert.equal(hash(fs.readFileSync(path.join(result.destination,file.path))),file.sha256);
});
test('extractor rejects traversal before writing any payload',windows,()=>{
  const result=extract([...executableEntries,['../escaped.txt','bad']]);assert.notEqual(result.status,0);assert.match(result.stderr,/unsafe_archive_path/);assert.equal(fs.existsSync(result.destination),false);assert.equal(fs.existsSync(path.join(result.root,'escaped.txt')),false);
});
test('extractor rejects case collisions, symbolic links and packaged user data',windows,()=>{
  for(const [entry,reason]of [[['ORLALAUNCHER.EXE','duplicate'],'duplicate_archive_path'],[['resources/link','target',0xa1ff0000],'archive_link_or_special_file'],[['Orla-data/save','bad'],'archive_contains_user_data']]){const result=extract([...executableEntries,entry]);assert.notEqual(result.status,0);assert.match(result.stderr,new RegExp(reason));assert.equal(fs.existsSync(result.destination),false);}
});
test('extractor refuses corrupt hashes and unexpected expanded sizes',windows,()=>{
  for(const parameters of [{expectedHash:'0'.repeat(64)},{expectedSize:1}]){const result=extract(executableEntries,parameters);assert.notEqual(result.status,0);assert.equal(fs.existsSync(result.destination),false);}
});
test('a package under its own base may be redirected, the metadata never',windows,async()=>{
  const artifactBaseUrl='https://packages.example.test/orla/releases/download/';
  const root=temp(),bytes=zip(executableEntries),payload=manifest({artifact:{url:artifactBaseUrl+'v0.2.6/package.zip',size:bytes.length,sha256:hash(bytes),unpackedSize:executableEntries.reduce((n,e)=>n+Buffer.byteLength(e[1]),0)}});const seen=[];
  const updater=createUpdater({...options,artifactBaseUrl,installDir:path.join(root,'win-unpacked'),manifestUrl:releaseBaseUrl+'stable.json',fetchImpl:async(url,opts)=>{seen.push([url,opts.redirect]);return new Response(url.endsWith('.json')?JSON.stringify(signed(payload)):bytes);}});
  write(path.join(root,'win-unpacked','OrlaLauncher.exe'),'old');assert.equal((await updater.check()).state,'available');assert.equal((await updater.download()).state,'staged');
  assert.deepEqual(seen,[[releaseBaseUrl+'stable.json','error'],[artifactBaseUrl+'v0.2.6/package.zip','follow']]);
  assert.throws(()=>verifyManifest(signed(manifest({artifact:{...payload.artifact,url:releaseBaseUrl+'package.zip'}})),{...options,artifactBaseUrl}),{code:'untrusted_release_url'});
  const plain=createUpdater({...options,artifactBaseUrl,installDir:path.join(temp(),'win-unpacked'),manifestUrl:releaseBaseUrl+'stable.json',fetchImpl:async url=>{if(url.endsWith('.json'))return new Response(JSON.stringify(signed(payload)));const r=new Response(bytes);Object.defineProperty(r,'url',{value:'http://packages.example.test/package.zip'});return r;}});
  assert.equal((await plain.check()).state,'available');await assert.rejects(plain.download(),{code:'invalid_release_url'});
});
test('download checks artifact bytes and cannot arm while a game is active',windows,async()=>{
  const root=temp(),bytes=zip(executableEntries),payload=manifest({artifact:{url:releaseBaseUrl+'package.zip',size:bytes.length,sha256:hash(bytes),unpackedSize:executableEntries.reduce((n,e)=>n+Buffer.byteLength(e[1]),0)}});let active=true,armedCalls=0;
  const updater=createUpdater({...options,installDir:path.join(root,'win-unpacked'),manifestUrl:releaseBaseUrl+'stable.json',isBusy:async()=>active,fetchImpl:async url=>new Response(url.endsWith('.json')?JSON.stringify(signed(payload)):bytes),spawnImpl:(file,args,opts)=>{if(args.some(x=>x.endsWith('apply.ps1'))){armedCalls++;assert.equal(opts.windowsHide,true);const child=new EventEmitter();child.unref=()=>{};queueMicrotask(()=>child.emit('spawn'));return child;}return spawn(file,args,opts);}});
  write(path.join(root,'win-unpacked','OrlaLauncher.exe'),'old');assert.equal((await updater.check()).state,'available');assert.equal((await updater.download()).state,'staged');await assert.rejects(updater.armForExit(),{code:'game_session_active'});assert.equal(updater.status().state,'staged');assert.equal(armedCalls,0);active=false;assert.equal((await updater.armForExit()).state,'waiting_for_exit');assert.equal(armedCalls,1);assert.equal(fs.readFileSync(path.join(root,'win-unpacked','OrlaLauncher.exe'),'utf8'),'old');
});
test('download corruption fails before extraction or apply',windows,async()=>{
  const root=temp(),bytes=zip(executableEntries),changed=Buffer.from(bytes);changed[35]^=1;const payload=manifest({artifact:{url:releaseBaseUrl+'package.zip',size:bytes.length,sha256:hash(bytes),unpackedSize:17}});let helperCalls=0;
  const updater=createUpdater({...options,installDir:path.join(root,'win-unpacked'),manifestUrl:releaseBaseUrl+'stable.json',fetchImpl:async url=>new Response(url.endsWith('.json')?JSON.stringify(signed(payload)):changed),spawnImpl:()=>{helperCalls++;throw Error('unexpected helper');}});await updater.check();await assert.rejects(updater.download(),{code:'artifact_hash_mismatch'});assert.equal(helperCalls,0);
});
test('apply preserves the Steam executable path and existing user saves',windows,()=>{
  const fixture=applyFixture(),result=fixture.run();assert.equal(result.status,0,result.stderr);assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'launcher');assert.equal(fs.readFileSync(path.join(fixture.plan.install,'Orla-data','saves','manual.dat'),'utf8'),'user-save');assert.equal(fs.readFileSync(path.join(fixture.plan.backup,'OrlaLauncher.exe'),'utf8'),'old-launcher');assert.equal(JSON.parse(fs.readFileSync(fixture.plan.result,'utf8')).status,'installed');
});
test('apply rejects a modified stage and an out-of-layout backup without touching install',windows,()=>{
  for(const mutate of [f=>write(path.join(f.plan.stage,'OrlaLauncher.exe'),'changed'),f=>{f.plan.backup=path.join(f.root,'unrelated');}]){const fixture=applyFixture();mutate(fixture);const result=fixture.run();assert.notEqual(result.status,0);assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'old-launcher');assert.equal(fs.readFileSync(path.join(fixture.plan.install,'Orla-data','saves','manual.dat'),'utf8'),'user-save');}
});
test('late apply failure rolls package and user saves back together',windows,()=>{
  const fixture=applyFixture();const source=fs.readFileSync(fixture.script,'utf8');write(fixture.script,source.replace("WriteStatus 'installed'","throw 'simulated_status_disk_failure'"));const result=fixture.run();assert.notEqual(result.status,0);assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'old-launcher');assert.equal(fs.readFileSync(path.join(fixture.plan.install,'Orla-data','saves','manual.dat'),'utf8'),'user-save');assert.equal(fs.readFileSync(path.join(fixture.plan.failed,'OrlaLauncher.exe'),'utf8'),'launcher');assert.equal(fs.existsSync(fixture.plan.backup),false);assert.equal(JSON.parse(fs.readFileSync(fixture.plan.result,'utf8')).status,'failed_rolled_back');
});
test('apply waits for its live parent process to exit before replacing files',windows,async()=>{
  const fixture=applyFixture(),parent=spawn(process.execPath,['-e',"process.stdout.write('ready');process.stdin.once('data',()=>process.exit(0));"],{windowsHide:true,stdio:['pipe','pipe','ignore']});let helper;
  try{
    await new Promise((resolve,reject)=>{parent.stdout.once('data',resolve);parent.once('error',reject);});fixture.plan.parentPid=parent.pid;write(fixture.planPath,JSON.stringify(fixture.plan));
    helper=spawn(path.join(process.env.SystemRoot||'C:\\Windows','System32','WindowsPowerShell','v1.0','powershell.exe'),['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',fixture.script,'-Plan',fixture.planPath],{windowsHide:true,stdio:'ignore'});const ended=new Promise((resolve,reject)=>{helper.once('exit',resolve);helper.once('error',reject);});
    const deadline=Date.now()+15000;while(!fs.existsSync(fixture.plan.result)){if(Date.now()>deadline)throw Error('helper did not become ready');await new Promise(resolve=>setTimeout(resolve,100));}
    assert.equal(JSON.parse(fs.readFileSync(fixture.plan.result,'utf8')).status,'waiting_for_exit');await new Promise(resolve=>setTimeout(resolve,700));assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'old-launcher');assert.equal(fs.existsSync(fixture.plan.backup),false);
    parent.stdin.end('\n');assert.equal(await ended,0);assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'launcher');
  }finally{if(parent.exitCode===null)parent.stdin.end('\n');if(helper&&helper.exitCode===null)helper.kill();}
});
test('retained helper recovers the original package after an interrupted first rename',windows,()=>{
  const fixture=applyFixture();write(path.join(path.dirname(fixture.plan.stage),'apply.json'),JSON.stringify(fixture.plan));fs.renameSync(fixture.plan.install,fixture.plan.backup);const result=fixture.recover();assert.equal(result.status,0,result.stderr);assert.equal(fs.readFileSync(path.join(fixture.plan.install,'OrlaLauncher.exe'),'utf8'),'old-launcher');assert.equal(fs.readFileSync(path.join(fixture.plan.install,'Orla-data','saves','manual.dat'),'utf8'),'user-save');
});
