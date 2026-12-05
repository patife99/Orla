'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
const {createUpdateLifecycle}=require('./update-lifecycle');
function setup({active=false,supported=true,state='staged',armError=null,gateError=null}={}){
  const calls=[],config=Object.freeze({warmup:'full',fps:60,language:'pt-BR'});let current=state;
  const updater={status:()=>({state:current,configured:true}),check:async()=>{calls.push('check');current='available';return updater.status();},download:async()=>{calls.push('download');current='staged';return updater.status();},armForExit:async()=>{calls.push('arm');if(armError)throw Error(armError);current='waiting_for_exit';}};
  const lifecycle=createUpdateLifecycle({updater,isBusy:async()=>active,canInstall:()=>supported,pauseLaunches:()=>{calls.push('gate');if(gateError)throw Error(gateError);},resumeLaunches:()=>calls.push('release'),quit:()=>calls.push('quit')});return{lifecycle,calls,config};
}
test('automatic check downloads only a verified available release',async()=>{const f=setup({state:'idle'});assert.equal((await f.lifecycle.check()).state,'staged');assert.deepEqual(f.calls,['check','download']);});
test('install is refused during gameplay without changing run configuration',async()=>{const f=setup({active:true});const before=JSON.stringify(f.config);await assert.rejects(f.lifecycle.install(),/game_session_active/);assert.deepEqual(f.calls,[]);assert.equal(JSON.stringify(f.config),before);});
test('shared or development launcher cannot install updates',async()=>{const f=setup({supported:false});await assert.rejects(f.lifecycle.install(),/update_install_unavailable/);assert.deepEqual(f.calls,[]);});
test('the launch gate is held before helper arming and quitting',async()=>{const f=setup();await f.lifecycle.install();assert.deepEqual(f.calls,['gate','arm','quit']);assert.equal((await f.lifecycle.status()).installing,true);});
test('a session starting during the first idle check is rejected by the server gate',async()=>{const f=setup({gateError:'already_running'});await assert.rejects(f.lifecycle.install(),/already_running/);assert.deepEqual(f.calls,['gate']);assert.equal((await f.lifecycle.status()).installing,false);});
test('helper failure releases the launch gate and leaves gameplay available',async()=>{const f=setup({armError:'update_helper_unavailable'});await assert.rejects(f.lifecycle.install(),/update_helper_unavailable/);assert.deepEqual(f.calls,['gate','arm','release']);assert.equal((await f.lifecycle.status()).installing,false);});
test('updates must finish staging before installation',async()=>{const f=setup({state:'downloading'});await assert.rejects(f.lifecycle.install(),/update_not_staged/);assert.deepEqual(f.calls,[]);});
test('double install requests cannot spawn two helpers',async()=>{const f=setup();const first=f.lifecycle.install();await assert.rejects(f.lifecycle.install(),/update_busy/);await first;assert.deepEqual(f.calls,['gate','arm','quit']);});
