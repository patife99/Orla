'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {EventEmitter}=require('node:events'),{PassThrough}=require('node:stream');
const root=fs.mkdtempSync(path.join(os.tmpdir(),'orla-list-test-'));
process.env.ORLA_HOME=path.join(root,'home');process.env.ORLA_ENGINE=path.join(root,'engine','Orla.exe');process.env.ORLA_GAME_ROOT=path.join(root,'games');
const shipped=path.join(root,'shipped','orla-pipelines.orlalist');process.env.ORLA_PIPELINE_LIST_FILE=shipped;
delete process.env.ORLA_ENGINE_DIAG;
fs.mkdirSync(path.dirname(process.env.ORLA_ENGINE),{recursive:true});fs.writeFileSync(process.env.ORLA_ENGINE,'');
fs.mkdirSync(path.join(root,'games','title'),{recursive:true});fs.writeFileSync(path.join(root,'games','title','game_scarlett_master.exe'),'');
const {createBridge}=require('./engine');
test.after(()=>fs.rmSync(root,{recursive:true,force:true}));
const settle=async()=>{for(let i=0;i<3;i++)await new Promise(resolve=>setImmediate(resolve));};
const runJson=run=>JSON.parse(fs.readFileSync(path.join(run.directory,'run.json'),'utf8'));
const requestOf=run=>fs.readFileSync(path.join(run.directory,'request.toml'),'utf8');
function engines(){
  const children=[],calls=[];
  const spawnImpl=(file,args)=>{calls.push({file,args});const child=new EventEmitter();child.stdout=new PassThrough();child.stderr=new PassThrough();child.pid=4242;queueMicrotask(()=>child.emit('spawn'));children.push(child);return child;};
  return {children,calls,spawnImpl};
}
function finish(child,code=0){child.stdout.end();child.stderr.end();child.emit('close',code,null);}
function make(){const {children,calls,spawnImpl}=engines();return {bridge:createBridge({closeRadeon:async()=>({found:[],closed:[],refused:[],unchecked:[]}),spawnImpl}),children,calls};}
const userList=path.join(root,'lists','mine.orlalist');
fs.mkdirSync(path.dirname(userList),{recursive:true});fs.writeFileSync(userList,'x');
const field=(text,name)=>JSON.parse(text.split('\n').find(l=>l.startsWith(name+' = ')).slice(name.length+3));

test('export and import start the engine through the injectable spawn with the list in the request',async()=>{
  const {bridge,children,calls}=make();
  const run=bridge.pipelines({action:'import',file:userList});
  assert.equal(run.action,'import');assert.deepEqual(runJson(run).list,{action:'import',shipped:false,name:'mine.orlalist'});
  assert.deepEqual(calls[0].args.slice(0,2),['aurora','--request']);
  const request=requestOf(run);assert.match(request,/^stage = "import"$/m);assert.equal(field(request,'list'),path.resolve(userList));assert.doesNotMatch(request,/shipped_list/);
  finish(children[0]);await settle();
  const out=path.join(root,'lists','out.orlalist');
  const exported=bridge.pipelines({action:'export',file:out});
  assert.match(requestOf(exported),/^stage = "export"$/m);assert.equal(field(requestOf(exported),'list'),out);
  finish(children[1]);await settle();
});
test('the list requests are refused before any process starts',()=>{
  const {bridge,calls}=make();
  const code=value=>{try{bridge.pipelines(value);}catch(e){return e.code;}return null;};
  assert.equal(code(null),'invalid_action');assert.equal(code([]),'invalid_action');
  assert.equal(code({action:'run',file:userList}),'invalid_action');
  assert.equal(code({action:'import',file:userList,extra:1}),'invalid_action');
  assert.equal(code({action:'import',file:'relative.orlalist'}),'list_path');
  assert.equal(code({action:'import',file:path.join(root,'lists','missing.orlalist')}),'list_missing');
  assert.equal(code({action:'export',file:path.join(root,'nowhere','x.orlalist')}),'list_path');
  assert.equal(code({action:'export',shipped:true}),'invalid_action');
  assert.equal(code({action:'import',shipped:'yes'}),'invalid_action');
  assert.equal(code({action:'import',shipped:true,file:userList}),'invalid_action');
  assert.equal(code({action:'import',shipped:true}),'list_shipped_missing');
  assert.equal(calls.length,0);
});
test('the included list is added to run, prepare and warm only while it exists and the setting is on',async()=>{
  const {bridge,children}=make();
  assert.equal(bridge.snapshot().pipelineList.shipped,false);
  const none=bridge.start('prepare');assert.doesNotMatch(requestOf(none),/shipped_list/);finish(children[0]);await settle();
  fs.mkdirSync(path.dirname(shipped),{recursive:true});fs.writeFileSync(shipped,'x');
  assert.equal(bridge.snapshot().pipelineList.shipped,true);
  for(const [i,stage] of ['run','prepare','warm'].entries()){
    const run=bridge.start(stage);assert.equal(field(requestOf(run),'shipped_list'),path.resolve(shipped),stage);finish(children[i+1]);await settle();
  }
  const resolve=bridge.start('resolve');assert.doesNotMatch(requestOf(resolve),/shipped_list/);finish(children[4]);await settle();
  bridge.saveConfig({...bridge.snapshot().config,use_shipped_list:false});
  const off=bridge.start('prepare');assert.doesNotMatch(requestOf(off),/shipped_list/);finish(children[5]);await settle();
  bridge.saveConfig({...bridge.snapshot().config,use_shipped_list:true});
  const now=bridge.pipelines({action:'import',shipped:true});
  assert.equal(field(requestOf(now),'list'),path.resolve(shipped));assert.equal(runJson(now).list.shipped,true);
  finish(children[6]);await settle();
});
test('the markers an import prints reach run.json, and the progress of the import is tracked',async()=>{
  const {bridge,children}=make();
  const run=bridge.pipelines({action:'import',file:userList});
  children[0].stdout.write('ORLA_STAGE import\nPROGRESS import 3 8\n');await settle();
  assert.deepEqual(bridge.snapshot().active.progress,{stage:'import',done:3,total:8,shaders:null});
  children[0].stdout.write('ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=other already=0\nORLA_PIPELINES_IMPORTED total=1 added=0 known=0 missing=0 used=0 build=same already=0\n');await settle();
  assert.deepEqual(runJson(run).pipelineList,{kind:'imported',total:10,added:6,known:3,missing:1,used:4,build:'other',already:false});
  finish(children[0]);await settle();
  assert.equal(bridge.snapshot().last.pipelineList.added,6);
});
test('an export result and an error line are recorded, and unknown lines are ignored',async()=>{
  const {bridge,children}=make();
  const run=bridge.pipelines({action:'export',file:path.join(root,'lists','o.orlalist')});
  children[0].stdout.write('ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=0 skipped_invalid=1 bytes=900\nORLA_PIPELINES_ERROR made_up\nPROGRESS import 9 5\n');await settle();
  const r=runJson(run);assert.equal(r.pipelineList.kind,'exported');assert.equal(r.pipelineList.entries,5);assert.equal(r.pipelineError,undefined);assert.equal(r.progress,null);
  children[0].stdout.write('ORLA_PIPELINES_ERROR list_empty\n');await settle();
  assert.equal(runJson(run).pipelineError,'list_empty');
  finish(children[0],1);await settle();
  assert.equal(bridge.snapshot().last.status,'failed');
});
test('a failed included list is shown while the launch goes on',async()=>{
  const {bridge,children}=make();
  const run=bridge.start('prepare');
  children[0].stdout.write('ORLA_STAGE import\nORLA_PIPELINES_ERROR shipped_failed\nORLA_STAGE checking\n');await settle();
  assert.equal(runJson(run).pipelineError,'shipped_failed');assert.equal(bridge.snapshot().active.stage,'checking');
  finish(children[0]);await settle();
});

const text=(()=>{globalThis.window={};require('./i18n');return window.ORLA_TEXT;})();
const KEYS=['pipelineList','pipelineListHelp','useShippedList','useShippedListHelp','pipelineListNone','importShippedNow','importList','exportList','exportListHelp','pipelineImport','pipelineExport','stage_import','stage_export','gameFiles','listImported','listAlready','listOtherBuild','listNoMatch','listExported','error_list_invalid','error_list_version','error_list_too_large','error_list_missing','error_list_path','error_list_empty','error_list_io','error_list_shipped_missing','error_shipped_failed'];
test('pipeline list texts exist in both languages without dashes or emojis',()=>{
  for(const key of KEYS){
    const value=text[key];assert.ok(Array.isArray(value)&&value.length===2,key);
    for(const part of value){assert.equal(typeof part,'string',key);assert.ok(part.trim().length>3,key);assert.ok(!part.includes('—'),key+' has an em dash');assert.ok(!/\p{Extended_Pictographic}/u.test(part),key+' has an emoji');}
  }
});
test('the import and export results carry their numbers and the Portuguese keeps its accents',()=>{
  for(const part of text.listImported)for(const name of ['{added}','{known}','{missing}'])assert.ok(part.includes(name),name);
  for(const part of text.listExported)for(const name of ['{entries}','{used}'])assert.ok(part.includes(name),name);
  assert.ok(text.pipelineList[0].includes('pipelines'));assert.ok(text.listImported[0].includes('já'));assert.ok(text.error_list_path[0].includes('não serve'));
  assert.ok(text.pipelineListHelp[0].includes('não'));assert.ok(text.error_list_empty[0].includes('Ainda'));
});
test('the desktop shell offers the pipeline list dialogs only to the page itself',()=>{
  const dir=__dirname,desktop=fs.readFileSync(path.join(dir,'desktop.js'),'utf8'),preload=fs.readFileSync(path.join(dir,'preload.js'),'utf8');
  assert.match(preload,/choosePipelineList:mode=>ipcRenderer\.invoke\('orla:pipeline-list',mode\)/);
  const handler=desktop.slice(desktop.indexOf("ipcMain.handle('orla:pipeline-list'"));
  assert.ok(handler.length>0);
  assert.match(handler.slice(0,400),/Untrusted caller/);assert.match(handler,/\.orlalist/);assert.match(handler,/showSaveDialog/);assert.match(handler,/showOpenDialog/);
  assert.match(desktop,/ORLA_PIPELINE_LIST_FILE=path\.join\(process\.resourcesPath,'pipelines','orla-pipelines\.orlalist'\)/);
});
// The keys and values the previous Aurora accepted in aurora.json: unknown keys refused, hud must be a boolean.
const OLDER_KEYS=Object.keys(require('./engine').defaults).filter(k=>k!=='use_shipped_list');
const olderAccepts=stored=>Object.keys(stored).every(k=>OLDER_KEYS.includes(k))&&typeof stored.hud==='boolean';
const configPath=path.join(root,'home','aurora.json');
const readStored=()=>JSON.parse(fs.readFileSync(configPath,'utf8'));
test('the saved config keeps a form the previous Aurora can still read, and reads back unchanged',()=>{
  for(const [hud,stored] of [['simple',true],['off',false]]){
    const {bridge}=make();
    const saved=bridge.saveConfig({...bridge.snapshot().config,hud});
    assert.equal(saved.hud,hud);
    assert.equal(readStored().hud,stored);assert.ok(!('use_shipped_list' in readStored()));assert.ok(olderAccepts(readStored()));
    assert.equal(make().bridge.snapshot().config.hud,hud);
  }
  const {bridge}=make();bridge.saveConfig({...bridge.snapshot().config,hud:'complete'});
  assert.equal(readStored().hud,'complete');assert.equal(make().bridge.snapshot().config.hud,'complete');
});
test('use_shipped_list is stored only when it is off, and both values read back', ()=>{
  const {bridge}=make();
  bridge.saveConfig({...bridge.snapshot().config,hud:'simple',use_shipped_list:false});
  assert.equal(readStored().use_shipped_list,false);assert.equal(make().bridge.snapshot().config.use_shipped_list,false);
  make().bridge.saveConfig({...make().bridge.snapshot().config,use_shipped_list:true});
  assert.ok(!('use_shipped_list' in readStored()));assert.equal(make().bridge.snapshot().config.use_shipped_list,true);
});
test('loading treats details, presence_state and game field by field', ()=>{
  const {loadConfig,defaults}=require('./engine');
  const game=path.resolve('/g','game_scarlett_master.exe');
  const loaded=loadConfig({...defaults,details:'Em\tLeonida',presence_state:'a\u007fb',game:game+'\u0085',memory_max:true,cap:30});
  assert.equal(loaded.config.details,defaults.details);assert.equal(loaded.config.presence_state,defaults.presence_state);
  assert.equal(loaded.config.game,'');assert.equal(loaded.config.memory_max,true);assert.equal(loaded.config.cap,30);
  assert.equal(loaded.dropped.length,3);
  const kept=loadConfig({...defaults,details:'Outro',game});
  assert.equal(kept.config.details,'Outro');assert.deepEqual(kept.dropped,[]);
});
test('the player sees the list path error, and the texts say what is really refused', ()=>{
  const desktop=fs.readFileSync(path.join(__dirname,'desktop.js'),'utf8');
  assert.ok(!/throw Error\('list_path'\)/.test(desktop));assert.match(desktop,/return \{error:'list_path'\}/);
  assert.match(text.error_invalid_presence[0],/tabula/);assert.match(text.error_invalid_presence[1],/tabs/);
  const feminine=/\b(essas|as|nenhuma) pipelines?\b|\bpipelines (novas|conhecidas|usadas)\b|\b(já conhecidas|as novas|usadas em)\b/i;
  for(const [key,value] of Object.entries(text))if(/pipeline/i.test(value[0])&&feminine.test(value[0]))assert.fail(key+': '+value[0]);
});
