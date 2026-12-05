'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),path=require('node:path');
const {checkEngines,stampPath,parseStamp}=require('./engines-check');
const R='release/Orla.exe',D='diag/Orla.exe',L='pipelines/orla-pipelines.orlalist';
const SAME='orla-build-stamp 1 '+'ab'.repeat(32)+'\n',OTHER='orla-build-stamp 1 '+'cd'.repeat(32)+'\n';
const statOf=files=>file=>{if(!(file in files))throw Object.assign(new Error('ENOENT'),{code:'ENOENT'});return {mtimeMs:files[file]};};
const readOf=stamps=>file=>{if(!(file in stamps))throw Object.assign(new Error('ENOENT'),{code:'ENOENT'});return stamps[file];};
const stamps=(release,diagnostic)=>({...(release===undefined?{}:{[stampPath(R)]:release}),...(diagnostic===undefined?{}:{[stampPath(D)]:diagnostic})});
const run=(files,st,extra={})=>checkEngines({release:R,diagnostic:D,stat:statOf(files),readStamp:readOf(st),...extra});
test('the stamp sits beside each engine',()=>{
  assert.equal(stampPath(path.join('target','release','Orla.exe')),path.join('target','release','Orla.stamp'));
  assert.equal(parseStamp(SAME),'ab'.repeat(32));
  for(const bad of ['','orla-build-stamp 2 '+'ab'.repeat(32),'orla-build-stamp 1 xyz','ab'.repeat(32),'orla-build-stamp 1 '+'AB'.repeat(32)])assert.equal(parseStamp(bad),null,bad);
});
test('a missing normal engine fails',()=>{
  const r=run({[D]:1000},stamps(undefined,SAME));
  assert.equal(r.ok,false);assert.equal(r.errors.length,1);
});
test('a missing measuring engine only warns',()=>{
  const r=run({[R]:1000},stamps(SAME));
  assert.equal(r.ok,true);assert.equal(r.errors.length,0);assert.equal(r.warnings.length,1);
});
test('two engines with the same stamp pass without warnings, however far apart they were built',()=>{
  assert.deepEqual(run({[R]:5*3600*1000,[D]:1000},stamps(SAME,SAME)),{ok:true,errors:[],warnings:[]});
});
test('engines with different stamps are an error that names both',()=>{
  const r=run({[R]:1,[D]:1},stamps(SAME,OTHER));
  assert.equal(r.ok,false);assert.equal(r.errors.length,1);assert.match(r.errors[0],/different source/);assert.ok(r.errors[0].includes(R)&&r.errors[0].includes(D));
});
test('an engine without a readable stamp is an error, so an old engine is never packaged by accident',()=>{
  const noRelease=run({[R]:1,[D]:1},stamps(undefined,SAME));
  assert.equal(noRelease.ok,false);assert.ok(noRelease.errors.some(e=>e.includes(stampPath(R))));
  const noDiag=run({[R]:1,[D]:1},stamps(SAME,undefined));
  assert.equal(noDiag.ok,false);assert.ok(noDiag.errors.some(e=>e.includes(stampPath(D))));
  const garbled=run({[R]:1,[D]:1},stamps(SAME,'nonsense'));
  assert.equal(garbled.ok,false);
});
test('a missing measuring engine needs no stamp for it',()=>{
  assert.deepEqual(run({[R]:1},stamps(SAME)).errors,[]);
});
test('a missing pipeline list is a warning, not an error',()=>{
  const r=run({[R]:1,[D]:1},stamps(SAME,SAME),{list:L});
  assert.equal(r.ok,true);assert.equal(r.errors.length,0);assert.equal(r.warnings.length,1);
  assert.ok(r.warnings[0].includes(L));assert.match(r.warnings[0],/pipeline list/);
});
test('a present pipeline list adds no warning and calls without a list behave as before',()=>{
  assert.deepEqual(run({[R]:1,[D]:1,[L]:5},stamps(SAME,SAME),{list:L}),{ok:true,errors:[],warnings:[]});
  assert.deepEqual(run({[R]:1,[D]:1},stamps(SAME,SAME)),{ok:true,errors:[],warnings:[]});
  const noEngine=run({[D]:1},stamps(undefined,SAME),{list:L});
  assert.equal(noEngine.ok,false);assert.equal(noEngine.errors.length,1);
});
test('an engine older than its stamp is refused, as the last build did not finish',()=>{
  const files={[R]:1000,[D]:2000,[stampPath(R)]:5000,[stampPath(D)]:1500};
  const r=run(files,stamps(SAME,SAME));
  assert.equal(r.ok,false);assert.equal(r.errors.length,1);
  assert.ok(r.errors[0].includes(R)&&!r.errors[0].includes(D));assert.match(r.errors[0],/older than its stamp/);
  const both=run({...files,[D]:100},stamps(SAME,SAME));
  assert.equal(both.errors.length,2);
});
test('an engine newer than its stamp passes, and so does one written in the same moment',()=>{
  assert.deepEqual(run({[R]:3000,[D]:3000,[stampPath(R)]:2000,[stampPath(D)]:3000},stamps(SAME,SAME)),{ok:true,errors:[],warnings:[]});
});
test('a missing stamp file is reported once, without a second error about its age',()=>{
  const r=run({[R]:1000,[D]:2000,[stampPath(D)]:1500},stamps(undefined,SAME));
  assert.equal(r.errors.length,1);assert.match(r.errors[0],/Missing or unreadable build stamp/);
});
const {sideFolderGaps}=require('./engines-check');
test('a side folder packaged beside the normal engine must also be packaged beside the measuring engine',()=>{
  const engines=[{from:'../../target/release/Orla.exe',to:'native/Orla.exe'},{from:'../../target/diag/Orla.exe',to:'native/diag/Orla.exe'}];
  assert.deepEqual(sideFolderGaps(engines),[]);
  assert.deepEqual(sideFolderGaps([...engines,{from:'../../bin/D3D12',to:'native/D3D12'}]),['native/D3D12']);
  assert.deepEqual(sideFolderGaps([...engines,{from:'../../bin/D3D12',to:'native/D3D12'},{from:'../../bin/D3D12',to:'native/diag/D3D12'}]),[]);
  assert.deepEqual(sideFolderGaps([...engines,{from:'../../bin/D3D12',to:'native/D3D12'},{from:'../../bin/other',to:'native/diag/D3D12'}]),['native/D3D12']);
  assert.deepEqual(sideFolderGaps([...engines,{from:'x.orlalist',to:'pipelines/x.orlalist'}]),[]);
});
