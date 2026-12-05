'use strict';
const fs=require('node:fs'),path=require('node:path');
const STAMP=/^orla-build-stamp 1 ([0-9a-f]{64})\s*$/;
// The stamp apps/orla/build.rs writes beside each engine: a fingerprint of the source the engine was built from.
const stampPath=exe=>path.join(path.dirname(exe),'Orla.stamp');
function parseStamp(text){const m=typeof text==='string'?STAMP.exec(text):null;return m?m[1]:null;}
// The build script writes the stamp before the engine is compiled and linked, so a build that stopped part way leaves an engine older than its stamp. A stamp that cannot be read is reported elsewhere.
function olderThanStamp(stat,exe){try{return stat(exe).mtimeMs<stat(stampPath(exe)).mtimeMs;}catch{return false;}}
// Checks the two engines (and the optional pipeline list) before packaging. `stat` throws when a file is missing; `readStamp` returns a stamp file's text or throws.
// Both engines must come from the same source: an older measuring engine refuses request fields the normal one accepts.
function checkEngines({release,diagnostic,list,stat,readStamp}){
  const errors=[],warnings=[];
  const exists=file=>{try{stat(file);return true;}catch{return false;}};
  const stampOf=exe=>{try{return parseStamp(readStamp(stampPath(exe)));}catch{return null;}};
  const normal=exists(release),measuring=exists(diagnostic);
  if(!normal)errors.push(`Missing ${release}. Build it with: cargo build --release -p orla`);
  if(!measuring)warnings.push(`Missing ${diagnostic}. The package will have no measuring engine (cargo build --profile diag -p orla --features diagnostics)`);
  if(readStamp){
    const stamps={};
    for(const [present,exe] of [[normal,release],[measuring,diagnostic]]){
      if(!present)continue;
      stamps[exe]=stampOf(exe);
      if(!stamps[exe])errors.push(`Missing or unreadable build stamp ${stampPath(exe)}. Rebuild ${exe} so it is written`);
      else if(olderThanStamp(stat,exe))errors.push(`${exe} is older than its stamp ${stampPath(exe)}: the last build did not finish. Build it again`);
    }
    if(stamps[release]&&stamps[diagnostic]&&stamps[release]!==stamps[diagnostic])errors.push(`${release} and ${diagnostic} were built from different source. Rebuild both from the same checkout`);
  }
  if(list&&!exists(list))warnings.push(`Missing ${list}. The package will have no pipeline list (export one from Aurora: Biblioteca, Exportar lista, saved as target/pipelines/orla-pipelines.orlalist)`);
  return {ok:errors.length===0,errors,warnings};
}
// Files and folders packaged beside native/Orla.exe (the D3D12 runtime folder, for one) are looked up relative to the running exe, so the measuring engine in native/diag needs the same ones.
function sideFolderGaps(resources){
  const targets=new Map(resources.map(r=>[r.to,r.from]));
  return resources.filter(r=>r.to.startsWith('native/')&&r.to!=='native/Orla.exe'&&!r.to.startsWith('native/diag/')&&targets.get('native/diag/'+r.to.slice('native/'.length))!==r.from).map(r=>r.to);
}
if(require.main===module){
  const target=path.resolve(__dirname,'../../target');
  const result=checkEngines({release:path.join(target,'release','Orla.exe'),diagnostic:path.join(target,'diag','Orla.exe'),list:path.join(target,'pipelines','orla-pipelines.orlalist'),stat:fs.statSync,readStamp:file=>fs.readFileSync(file,'utf8')});
  for(const gap of sideFolderGaps(require('./package.json').build.extraResources))result.errors.push(`${gap} is packaged beside the normal engine but not beside the measuring engine (native/diag)`);
  result.ok=result.errors.length===0;
  for(const w of result.warnings)console.warn('warning: '+w);
  for(const e of result.errors)console.error('error: '+e);
  process.exitCode=result.ok?0:1;
}
module.exports={sideFolderGaps,checkEngines,stampPath,parseStamp};
