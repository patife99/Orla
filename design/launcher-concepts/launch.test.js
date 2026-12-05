'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {EventEmitter}=require('node:events'),{PassThrough}=require('node:stream');
const root=fs.mkdtempSync(path.join(os.tmpdir(),'orla-launch-test-'));
process.env.ORLA_HOME=path.join(root,'home');process.env.ORLA_ENGINE=path.join(root,'engine','Orla.exe');process.env.ORLA_GAME_ROOT=path.join(root,'games');
delete process.env.ORLA_ENGINE_DIAG;
fs.mkdirSync(path.dirname(process.env.ORLA_ENGINE),{recursive:true});fs.writeFileSync(process.env.ORLA_ENGINE,'');
fs.mkdirSync(path.join(root,'games','title'),{recursive:true});fs.writeFileSync(path.join(root,'games','title','game_scarlett_master.exe'),'');
const {createBridge}=require('./engine');
test.after(()=>fs.rmSync(root,{recursive:true,force:true}));
const settle=async()=>{for(let i=0;i<3;i++)await new Promise(resolve=>setImmediate(resolve));};
const runJson=run=>JSON.parse(fs.readFileSync(path.join(run.directory,'run.json'),'utf8'));
function engines(){
  const children=[];
  const spawnImpl=()=>{const child=new EventEmitter();child.stdout=new PassThrough();child.stderr=new PassThrough();child.pid=4242;queueMicrotask(()=>child.emit('spawn'));children.push(child);return child;};
  return {children,spawnImpl};
}
function finish(child){child.stdout.end();child.stderr.end();child.emit('close',0,null);}
const refusedReport={found:['AMDRSServ.exe'],closed:[],refused:[{image:'AMDRSServ.exe',reason:'denied',code:1,message:'Access is denied.'}],unchecked:[]};
const COMMIT='ORLA_COMMIT advice=restart limit_mb=76725 available_mb=46088 pagefile_mb=11264 configured_mb=32768 configured_max_mb=49152 managed=0 free_mb=0 need_mb=49152';
function make(closeRadeon){const {children,spawnImpl}=engines(),calls={n:0},bridge=createBridge({closeRadeon:closeRadeon??(async()=>{calls.n++;return refusedReport;}),spawnImpl});return {bridge,children,calls};}
test('a game start closes the Radeon Software processes and records the result in run.json',async()=>{
  const {bridge,children,calls}=make();
  const run=bridge.start('run');
  assert.equal(calls.n,1);
  await settle();
  assert.deepEqual(runJson(run).radeon,{status:'done',...refusedReport});
  finish(children[0]);await settle();
});
test('the commit line reaches run.json once and both notices reach the session',async()=>{
  const {bridge,children}=make();
  const run=bridge.start('run');
  children[0].stdout.write(COMMIT+'\n');children[0].stdout.write(COMMIT.replace('advice=restart','advice=enough')+'\n');
  await settle();
  assert.equal(runJson(run).commit.advice,'restart');
  assert.deepEqual(bridge.snapshot().active.notices,[{key:'commit_restart',free:45,need:48},{key:'radeonRefused',names:'AMDRSServ.exe'}]);
  finish(children[0]);await settle();
  assert.deepEqual(bridge.snapshot().last.notices.map(n=>n.key),['commit_restart','radeonRefused']);
});
test('nothing is closed with the setting off or for a stage that is not play',async()=>{
  const {bridge,children,calls}=make();
  const config=bridge.snapshot().config;
  bridge.saveConfig({...config,close_radeon:false});
  const run=bridge.start('run');await settle();
  assert.equal(calls.n,0);assert.equal('radeon' in runJson(run),false);
  finish(children[0]);await settle();
  bridge.saveConfig({...config,close_radeon:true});
  bridge.start('prepare');await settle();
  assert.equal(calls.n,0);
  finish(children[1]);await settle();
});
test('a close that fails is recorded and the launch goes on',async()=>{
  const {bridge,children}=make(()=>{throw Error('boom');});
  const run=bridge.start('run');await settle();
  assert.deepEqual(runJson(run).radeon,{status:'failed',message:'boom'});
  assert.equal(bridge.snapshot().active.id,run.id);
  finish(children[0]);await settle();
});
function saved(value){fs.mkdirSync(process.env.ORLA_HOME,{recursive:true});fs.writeFileSync(path.join(process.env.ORLA_HOME,'aurora.json'),JSON.stringify(value));}
const errorLog=()=>{try{return fs.readFileSync(path.join(process.env.ORLA_HOME,'launcher-errors.log'),'utf8');}catch{return '';}};
test('a saved config whose extra is now refused keeps the game path and the profile',()=>{
  const {defaults}=require('./engine'),game=path.join(root,'games','title','game_scarlett_master.exe');
  saved({...defaults,game,profile:'Fluidez',language:'en',extra:'ORLA_HOME=elsewhere'});
  const before=errorLog().length;
  const {bridge}=make();
  const config=bridge.snapshot().config;
  assert.equal(config.extra,'');assert.equal(config.game,path.resolve(game));assert.equal(config.profile,'Fluidez');assert.equal(config.language,'en');
  assert.match(errorLog().slice(before),/aurora\.json: extra dropped \(extra_not_allowed\)/);
});
test('an unknown draw distance or panel choice falls back and everything else stays',()=>{
  const {defaults}=require('./engine'),game=path.join(root,'games','title','game_scarlett_master.exe');
  saved({...defaults,game,cap:60,draw_distance:'huge',hud:'big'});
  const {bridge}=make();
  const config=bridge.snapshot().config;
  assert.equal(config.draw_distance,'console');assert.equal(config.hud,'simple');assert.equal(config.cap,60);assert.equal(config.game,path.resolve(game));
});
test('a saved config that is broken in another field is still reset whole, with one log line',()=>{
  const {defaults}=require('./engine');
  saved({...defaults,cap:240});
  const before=errorLog().length;
  const {bridge}=make();
  assert.equal(bridge.snapshot().config.cap,0);
  assert.match(errorLog().slice(before),/aurora\.json: invalid_config/);
});
