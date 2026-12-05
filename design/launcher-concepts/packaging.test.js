'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const pkg=JSON.parse(fs.readFileSync(path.join(__dirname,'package.json'),'utf8'));
test('every local require of a packaged file is itself packaged',()=>{
  const listed=new Set(pkg.build.files);
  for(const file of pkg.build.files.filter(f=>f.endsWith('.js'))){
    const source=fs.readFileSync(path.join(__dirname,file),'utf8');
    for(const m of source.matchAll(/require\('\.\/([\w.-]+)'\)/g)){
      const name=m[1].endsWith('.js')||m[1].endsWith('.json')?m[1]:m[1]+'.js';
      assert.ok(listed.has(name),`${file} requires ./${m[1]}, which is not in build.files`);
    }
  }
});
test('the package carries the normal engine and the measuring engine under the same file name',()=>{
  const engines=pkg.build.extraResources.filter(r=>r.to.startsWith('native/'));
  assert.deepEqual(engines,[
    {from:'../../target/release/Orla.exe',to:'native/Orla.exe'},
    {from:'../../target/diag/Orla.exe',to:'native/diag/Orla.exe'},
  ]);
});
test('packaging checks the engines first and the check script is not shipped',()=>{
  assert.equal(pkg.scripts.prebuild,'node engines-check.js');
  assert.ok(!pkg.build.files.includes('engines-check.js'));
  assert.match(pkg.scripts.check,/node --check engines-check\.js/);
});
test('the pipeline list ships as an optional resource outside native/',()=>{
  const lists=pkg.build.extraResources.filter(r=>r.to.startsWith('pipelines/'));
  assert.deepEqual(lists,[{from:'../../target/pipelines/orla-pipelines.orlalist',to:'pipelines/orla-pipelines.orlalist'}]);
  assert.match(pkg.scripts.test,/pipeline-list\.test\.js/);
});
test('every side folder of the normal engine is packaged beside the measuring engine too',()=>{
  const {sideFolderGaps}=require('./engines-check');
  assert.deepEqual(sideFolderGaps(pkg.build.extraResources),[]);
});
