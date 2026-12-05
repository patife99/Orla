const {test}=require('node:test'),assert=require('node:assert/strict');
const {validate,makeRequest,launchConfig,defaults,canContinueWarmup,continuation,warmProgress,resumedProgress,checkListPath,includedList,listLine}=require('./engine');
const path=require('node:path');
test('incompatible graphics settings are rejected before launching',()=>{
  assert.throws(()=>validate({...defaults,upscaler:'Jogo',framegen:true}),/fg_requires_fsr/);
  assert.throws(()=>validate({...defaults,cap:240}),/invalid_config/);
  assert.throws(()=>validate({...defaults,language:'fr'}),/invalid_config/);
  assert.throws(()=>validate({...defaults,command:'calc.exe'}),/invalid_config/);
});
test('request keeps game paths quoted and forwards real options and locale',()=>{
  const game=process.platform==='win32'?'P:\\My game\\game_scarlett_master.exe':'/tmp/My game/game_scarlett_master.exe';
  const config=validate({...defaults,game,language:'en',hud:false,cap:60});
  const request=makeRequest(config,'resolve');assert.match(request,/language = "en"/);assert.match(request,/hud = "off"/);assert.match(request,/cap = 60/);
  const pathLine=request.split('\n').find(s=>s.startsWith('game = '));assert.equal(JSON.parse(pathLine.slice(7)),config.game);
  assert.throws(()=>validate({...defaults,game:'P:\\cmd.exe'}),/invalid_game/);
  assert.throws(()=>validate({...defaults,details:'line\nbreak'}),/invalid_presence/);
});
test('the FPS panel choice migrates old booleans and rejects unknown names',()=>{
  assert.equal(validate({...defaults,hud:true}).hud,'simple');
  assert.equal(validate({...defaults,hud:false}).hud,'off');
  assert.equal(validate({...defaults,hud:'complete'}).hud,'complete');
  assert.throws(()=>validate({...defaults,hud:'big'}),/invalid_config/);
  assert.equal(defaults.hud,'simple');
  assert.match(makeRequest(validate({...defaults,hud:'complete'}),'run'),/^hud = "complete"$/m);
});
test('edited benchmark profiles are marked custom rather than overstated',()=>{
  assert.equal(validate({...defaults,profile:'Portwatch',framegen:true}).profile,'Personalizado');
});
test('Portwatch resolves legacy auto output to UHD and respects explicit custom sizes',()=>{
  const legacy=validate({...defaults,profile:'Portwatch',output:'auto'});
  assert.equal(legacy.profile,'Portwatch');
  assert.match(makeRequest(legacy,'run'),/^output = "3840x2160"$/m);
  const custom=validate({...legacy,output:'2560x1440'});
  assert.equal(custom.profile,'Personalizado');
  assert.equal(custom.output,'2560x1440');
});
test('warmup modes migrate legacy settings and reach the native request',()=>{
  assert.equal(validate({prepare:false}).warmup,'background');
  assert.equal(validate({prepare:true}).warmup,'full');
  for(const warmup of ['full','half','startup','background']){
    const config=validate({...defaults,warmup});
    assert.equal(config.prepare,warmup!=='background');
    assert.match(makeRequest(config,'prepare'),new RegExp('warmup = "'+warmup+'"'));
    assert.match(makeRequest(config,'run'),/warmup = "full"/);
    assert.match(makeRequest(config,'run'),/prepare = true/);
    assert.equal(launchConfig(config,'run').warmup,'full');
    assert.equal(config.warmup,warmup);
  }
  assert.throws(()=>validate({...defaults,warmup:'fake'}),/invalid_config/);
});
test('hotkeys reject collisions and reserved diagnostic keys before launching',()=>{
  assert.throws(()=>validate({...defaults,key_menu:'F3'}),/invalid_hotkeys/);
  for(const key_menu of ['F9','F11','Escape','Alt+F4'])assert.throws(()=>validate({...defaults,key_menu}),/invalid_hotkeys/);
  const request=makeRequest(validate({...defaults,key_menu:'Home',key_mouse:'Insert',key_help:'End'}),'resolve');
  assert.match(request,/key_menu = "Home"/);assert.match(request,/key_mouse = "Insert"/);assert.match(request,/key_help = "End"/);
});
test('worker count is bounded by available CPU capacity and reaches the engine',()=>{
  const max=Math.min(require('node:os').availableParallelism(),32);
  assert.equal(validate({}).warm_workers,0);
  for(const n of [-1,1.5,max+1,'4'])assert.throws(()=>validate({...defaults,warm_workers:n}),/invalid_workers/);
  assert.match(makeRequest(validate({...defaults,warm_workers:Math.min(4,max)}),'run'),new RegExp('warm_workers = '+Math.min(4,max)));
});

test('motion blur is off by default and explicitly reaches the renderer',()=>{
  assert.equal(validate({}).motion_blur,false);
  assert.match(makeRequest(validate({motion_blur:true}),'run'),/motion_blur = true/);
  assert.throws(()=>validate({motion_blur:'false'}),/invalid_config/);
});
test('GPU texture preparation is opt-in across old profiles and native requests',()=>{
  assert.equal(validate({}).memory_max,false);
  for(const enabled of [false,true]){
    const config=validate({profile:'Portwatch',memory_max:enabled});
    assert.equal(config.profile,'Portwatch');
    assert.match(makeRequest(config,'run'),new RegExp('^memory_max = '+enabled+'$','m'));
  }
  assert.throws(()=>validate({memory_max:'true'}),/invalid_config/);
});
test('high-resolution texture reuse preserves old profiles and emits a typed native option',()=>{
  const previous={language:'en',warmup:'half',motion_blur:true};
  const migrated=validate(previous);
  assert.equal(migrated.reuse_texture_mips,false);
  for(const enabled of [false,true]){
    const saved=validate({...previous,reuse_texture_mips:enabled});
    const restored=validate(JSON.parse(JSON.stringify(saved)));
    assert.deepEqual(restored,{...migrated,reuse_texture_mips:enabled});
    assert.match(makeRequest(restored,'run'),new RegExp('^reuse_texture_mips = '+enabled+'$','m'));
  }
  for(const invalid of [null,'true',1])assert.throws(()=>validate({...previous,reuse_texture_mips:invalid}),/invalid_config/);
});
test('continuing into gameplay requires real warm progress and a pending run',()=>{
  const run={action:'run',config:{allow_early_start:true},status:'running',stage:'warm',shaderCounts:{done:5,total:9},progress:{stage:'warm',done:10000,total:20000}};
  assert.equal(canContinueWarmup(run),true);
  assert.equal(canContinueWarmup({...run,config:defaults}),false);
  assert.equal(validate({}).output,'3840x2160');
  assert.throws(()=>validate({output:'bad'}),/invalid_config/);
  assert.match(makeRequest(validate({output:'1920x1080'}),'run'),/output = "1920x1080"/);
  for(const patch of [{action:'prepare'},{stage:'shaders'},{status:'cancelling'},{continuationRequested:true},{progress:{stage:'warm',done:9999,total:20000}},{progress:{stage:'warm',done:10000,total:10000}}])assert.equal(canContinueWarmup({...run,...patch}),false);
  assert.equal(canContinueWarmup(null),false);
  for(const [done,total,allowed,target] of [[0,0,false,0],[0,1,false,1],[1,1,false,1],[2343,4688,false,2344],[2344,4688,true,2344],[3097,4688,true,2344],[10000,30001,false,15001],[15000,30001,false,15001],[15001,30001,true,15001]]){
    const policy=continuation({...run,progress:{stage:'warm',done,total}});
    assert.equal(policy.pipelines.target,target);assert.equal(policy.allowed,allowed);
  }
  for(const shaderCounts of [null,{done:4,total:9},{done:-1,total:2},{done:2,total:1},{done:1,total:null}]){
    assert.equal(canContinueWarmup({...run,shaderCounts}),false);
  }
  assert.equal(canContinueWarmup({...run,shaderCounts:{done:0,total:0}}),true);
  assert.equal(canContinueWarmup({...run,progress:{stage:'shaders',done:8,total:9}}),false);
});
test('warm progress requires a complete native PSO sample with matching success counters',()=>{
  assert.equal(warmProgress('PROGRESS warm 3097 4688 3000 97 2').done,3097);
  for(const line of ['PROGRESS shaders 3097 4688 3000 97 2','PROGRESS warm 3097 4688','PROGRESS warm 3097 4688 3000 1 2','PROGRESS warm 2 1 0 2 1','PROGRESS warm 0 9007199254740992 0 0 0'])assert.equal(warmProgress(line),null);
});
test('background totals start from the saved foreground checkpoint',()=>{
  const base={done:3097,total:4688};
  assert.deepEqual(resumedProgress(base,{done:0,total:1591}),{done:3097,total:4688,target:2344});
  assert.equal(resumedProgress(base,{done:1591,total:1591}).done,4688);
});
test('performance sampling is off by default, survives old saved configs and reaches the native request',()=>{
  assert.equal(defaults.hot,false);
  const saved=JSON.parse(JSON.stringify(defaults));
  delete saved.hot;
  const migrated=validate(saved);
  assert.equal(migrated.hot,false);
  assert.match(makeRequest(migrated,'run'),/^hot = false$/m);
  const on=validate({...saved,hot:true});
  assert.equal(on.hot,true);
  assert.deepEqual(validate(JSON.parse(JSON.stringify(on))),on);
  assert.match(makeRequest(on,'run'),/^hot = true$/m);
  for(const invalid of [null,'true',1])assert.throws(()=>validate({...saved,hot:invalid}),/invalid_config/);
});
test('draw distance and extra switches default to the console picture, survive old saved configs and reach the native request',()=>{
  assert.equal(defaults.draw_distance,'console');
  assert.equal(defaults.extra,'');
  const saved=JSON.parse(JSON.stringify(defaults));
  delete saved.draw_distance;delete saved.extra;
  const migrated=validate(saved);
  assert.equal(migrated.draw_distance,'console');
  assert.equal(migrated.extra,'');
  assert.match(makeRequest(migrated,'run'),/^draw_distance = "console"$/m);
  assert.match(makeRequest(migrated,'run'),/^extra = ""$/m);
  const on=validate({...saved,draw_distance:'minimal',extra:' ORLA_A=1 ; ORLA_B = 0.5 '});
  assert.equal(on.extra,'ORLA_A=1;ORLA_B=0.5');
  assert.deepEqual(validate(JSON.parse(JSON.stringify(on))),on);
  assert.match(makeRequest(on,'run'),/^draw_distance = "minimal"$/m);
  assert.match(makeRequest(on,'run'),/^extra = "ORLA_A=1;ORLA_B=0.5"$/m);
});
test('draw distance and extra switches take the Portwatch profile away',()=>{
  assert.equal(validate({...defaults,profile:'Portwatch'}).profile,'Portwatch');
  assert.equal(validate({...defaults,profile:'Portwatch',draw_distance:'reduced'}).profile,'Personalizado');
  assert.equal(validate({...defaults,profile:'Portwatch',extra:'ORLA_A=1'}).profile,'Personalizado');
});
test('bad draw distances and extra switches are refused before launching',()=>{
  for(const invalid of ['far',null,1,'Console'])assert.throws(()=>validate({...defaults,draw_distance:invalid}),/invalid_config/);
  for(const invalid of [null,1,'a b','ORLA_A=a/b','orla_a=1','ORLA_A=1;ORLA_A=2'])assert.throws(()=>validate({...defaults,extra:invalid}),/invalid_extra/);
  for(const denied of ['ORLA_LOG_FILE=x','ORLA_PC_DXC=x','ORLA_HOT=1','ORLA_HOME=x'])assert.throws(()=>validate({...defaults,extra:denied}),/extra_not_allowed/);
  const quoted=validate({...defaults,extra:'ORLA_A=1;ORLA_B=2'});
  const line=makeRequest(quoted,'run').split('\n').find(s=>s.startsWith('extra = '));
  assert.equal(JSON.parse(line.slice(8)),'ORLA_A=1;ORLA_B=2');
});

test('pickEngine uses the measuring engine only for the play stage with measuring on',()=>{
  const {pickEngine}=require('./engine');
  const base={normal:'n.exe',measuring:'m.exe',stage:'run',hot:true,exists:()=>true};
  assert.deepEqual(pickEngine({...base,hot:false}),{path:'n.exe',kind:'normal',fallback:false});
  assert.deepEqual(pickEngine(base),{path:'m.exe',kind:'measuring',fallback:false});
  assert.deepEqual(pickEngine({...base,exists:()=>false}),{path:'n.exe',kind:'normal',fallback:true});
  for(const stage of ['prepare','warm','resolve'])assert.deepEqual(pickEngine({...base,stage}),{path:'n.exe',kind:'normal',fallback:false});
  assert.deepEqual(pickEngine({...base,measuring:null}),{path:'n.exe',kind:'normal',fallback:false});
});
test('the supervisor commit line is read strictly',()=>{
  const {commitLine}=require('./engine');
  const line='ORLA_COMMIT advice=restart limit_mb=76725 available_mb=46088 pagefile_mb=11264 configured_mb=32768 configured_max_mb=49152 managed=0 free_mb=0 need_mb=49152';
  assert.deepEqual(commitLine(line),{advice:'restart',limitMb:76725,availableMb:46088,pagefileMb:11264,configuredMb:32768,configuredMaxMb:49152,managed:false,freeMb:0,needMb:49152});
  assert.equal(commitLine(line.replace('managed=0','managed=1')).managed,true);
  assert.equal(commitLine(line.replace('restart','busy')).advice,'busy');
  for(const bad of [line.replace('restart','reboot'),line.replace(' need_mb=49152',''),line+' extra=1',line.replace('46088','-1'),line.replace('46088','4.5'),line.replace('46088','9007199254740993'),line.replace('managed=0','managed=2'),line.replace('free_mb=0','limit_mb=0'),' '+line,line+' '])assert.equal(commitLine(bad),null,bad);
});
test('launch notices come only from known advice and known Radeon Software images',()=>{
  const {commitLine,launchNotices}=require('./engine');
  const line='ORLA_COMMIT advice=restart limit_mb=76725 available_mb=46088 pagefile_mb=11264 configured_mb=32768 configured_max_mb=49152 managed=0 free_mb=0 need_mb=49152';
  const commit=commitLine(line);
  assert.deepEqual(launchNotices({}),[]);assert.deepEqual(launchNotices(null),[]);
  assert.deepEqual(launchNotices({commit}),[{key:'commit_restart',free:45,need:48}]);
  for(const advice of ['enough','grows','unknown'])assert.deepEqual(launchNotices({commit:{...commit,advice}}),[]);
  for(const advice of ['enlarge','busy','free_disk'])assert.equal(launchNotices({commit:{...commit,advice}})[0].key,'commit_'+advice);
  const radeon={status:'done',found:['AMDRSServ.exe'],closed:[],refused:[{image:'AMDRSServ.exe',reason:'denied',code:1,message:'x'},{image:'evil.exe',reason:'denied',code:1,message:'x'}],unchecked:[]};
  assert.deepEqual(launchNotices({commit,radeon}),[{key:'commit_restart',free:45,need:48},{key:'radeonRefused',names:'AMDRSServ.exe'}]);
  assert.deepEqual(launchNotices({radeon:{status:'closing'}}),[]);
});
test('the request file carries no launcher-only setting',()=>{
  const text=makeRequest(validate({}),'run');
  assert.doesNotMatch(text,/close_radeon/);assert.doesNotMatch(text,/welcomed/);
});

const rootDir=path.parse(process.cwd()).root;
const abs=(...parts)=>path.resolve(rootDir,...parts);
const entry=(kind,size=1)=>({isFile:()=>kind==='file',isDirectory:()=>kind==='dir',isSymbolicLink:()=>kind==='link',size});
function fakeFs(entries){
  const find=p=>{const e=entries[path.resolve(p)];if(!e)throw Object.assign(Error('ENOENT'),{code:'ENOENT'});return e;};
  return {lstatSync:find,statSync:find};
}
const codeOf=fn=>{try{fn();}catch(e){return e.code;}return null;};
test('pipeline list paths are checked before the engine sees them',()=>{
  const list=abs('lists','a.orlalist'),fsApi=fakeFs({[list]:entry('file'),[abs('lists')]:entry('dir'),[abs('lists','link.orlalist')]:entry('link'),[abs('lists','dir.orlalist')]:entry('dir'),[abs('lists','big.orlalist')]:entry('file',64*1024*1024+1),[abs('lists','edge.orlalist')]:entry('file',64*1024*1024)});
  for(const bad of ['a.orlalist','lists/a.orlalist',abs('lists','a.txt'),abs('lists','a.orlalist\n'),abs('lists','a\0.orlalist'),abs('x'.repeat(1025)+'.orlalist'),'',null,7])for(const action of ['import','export'])assert.equal(codeOf(()=>checkListPath(bad,action,fsApi)),'list_path',`${action} ${String(bad).slice(0,20)}`);
  assert.equal(checkListPath(list,'import',fsApi),path.resolve(list));
  assert.equal(checkListPath(abs('lists','edge.orlalist'),'import',fsApi),abs('lists','edge.orlalist'));
  assert.equal(codeOf(()=>checkListPath(abs('lists','none.orlalist'),'import',fsApi)),'list_missing');
  assert.equal(codeOf(()=>checkListPath(abs('lists','link.orlalist'),'import',fsApi)),'list_missing');
  assert.equal(codeOf(()=>checkListPath(abs('lists','dir.orlalist'),'import',fsApi)),'list_missing');
  assert.equal(codeOf(()=>checkListPath(abs('lists','big.orlalist'),'import',fsApi)),'list_too_large');
  assert.equal(checkListPath(abs('lists','new.orlalist'),'export',fsApi),abs('lists','new.orlalist'));
  assert.equal(checkListPath(list,'export',fsApi),path.resolve(list));
  assert.equal(codeOf(()=>checkListPath(abs('nowhere','a.orlalist'),'export',fsApi)),'list_path');
  assert.equal(codeOf(()=>checkListPath(abs('lists','link.orlalist'),'export',fsApi)),'list_path');
  assert.equal(codeOf(()=>checkListPath(abs('lists','dir.orlalist'),'export',fsApi)),'list_path');
  assert.equal(checkListPath(abs('lists','Upper.ORLALIST'),'export',fsApi),abs('lists','Upper.ORLALIST'));
});
test('list paths the engine would refuse never leave the launcher',()=>{
  // The engine refuses every Unicode control character (char::is_control), not only the C0 ones, and the TOML request cannot carry a lone surrogate.
  const fsApi=fakeFs({[abs('lists')]:entry('dir'),[abs('lists','a\u0085.orlalist')]:entry('file'),[abs('lists','a\ud800.orlalist')]:entry('file'),[abs('lists','\u{1F600}.orlalist')]:entry('file')});
  for(const action of ['import','export']){
    assert.equal(codeOf(()=>checkListPath(abs('lists','a\u0085.orlalist'),action,fsApi)),'list_path',action);
    assert.equal(codeOf(()=>checkListPath(abs('lists','a\ud800.orlalist'),action,fsApi)),'list_path',action);
    assert.equal(checkListPath(abs('lists','\u{1F600}.orlalist'),action,fsApi),abs('lists','\u{1F600}.orlalist'),action);
  }
  // The engine counts the path it receives, after resolving: a rooted path gains its drive.
  if(process.platform==='win32'){
    const rooted=path.sep+'x'.repeat(1024-1-'.orlalist'.length)+'.orlalist';
    assert.equal(rooted.length,1024);
    assert.equal(codeOf(()=>checkListPath(rooted,'import',fakeFs({[path.resolve(rooted)]:entry('file')}))),'list_path');
  }
});
test('the included list goes only into run, prepare and warm, and only with a path the engine takes',()=>{
  const on={use_shipped_list:true},file=abs('pkg','orla-pipelines.orlalist'),there=()=>true;
  for(const stage of ['run','prepare','warm'])assert.equal(includedList(on,stage,file,there),file,stage);
  for(const stage of ['resolve','import','export'])assert.equal(includedList(on,stage,file,there),'',stage);
  assert.equal(includedList({use_shipped_list:false},'prepare',file,there),'');
  assert.equal(includedList(on,'prepare',file,()=>false),'');
  for(const bad of [abs('pkg','a\u0085.orlalist'),abs('pkg','a.txt'),abs('x'.repeat(1025)+'.orlalist'),'pkg/a.orlalist'])assert.equal(includedList(on,'prepare',bad,there),'',bad.slice(0,20));
});
test('requests carry the list only for list actions and the included list only when preparing',()=>{
  const config=validate({...defaults}),list=abs('lists','a.orlalist');
  const imported=makeRequest(config,'import',{list});
  assert.match(imported,/^stage = "import"$/m);assert.equal(JSON.parse(imported.split('\n').find(s=>s.startsWith('list = ')).slice(7)),list);assert.doesNotMatch(imported,/shipped_list/);
  assert.match(makeRequest(config,'export',{list}),/^list = /m);
  for(const stage of ['run','prepare','warm']){
    const request=makeRequest(config,stage,{shipped:list});
    assert.equal(JSON.parse(request.split('\n').find(s=>s.startsWith('shipped_list = ')).slice(15)),list);assert.doesNotMatch(request,/^list = /m);
  }
  for(const stage of ['resolve','import','export'])assert.doesNotMatch(makeRequest(config,stage,{shipped:list}),/shipped_list/);
  for(const stage of ['run','prepare','warm','resolve'])assert.doesNotMatch(makeRequest(config,stage,{list}),/^list = /m);
  assert.doesNotMatch(makeRequest(config,'run'),/list/);assert.doesNotMatch(makeRequest(config,'import'),/list/);
  assert.doesNotMatch(makeRequest(config,'run',{shipped:''}),/list/);
});
test('the included list setting is a validated boolean that defaults on',()=>{
  assert.equal(defaults.use_shipped_list,true);
  assert.equal(validate({...defaults,use_shipped_list:false}).use_shipped_list,false);
  assert.equal(validate({game:''}).use_shipped_list,true);
  assert.throws(()=>validate({...defaults,use_shipped_list:'yes'}),/invalid_config/);
  assert.doesNotMatch(makeRequest(validate({...defaults}),'run'),/use_shipped_list/);
});
test('list markers are parsed strictly',()=>{
  assert.deepEqual(listLine('ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=same already=0'),{kind:'imported',total:10,added:6,known:3,missing:1,used:4,build:'same',already:false});
  assert.deepEqual(listLine('ORLA_PIPELINES_IMPORTED total=7 added=0 known=7 missing=0 used=2 build=other already=1'),{kind:'imported',total:7,added:0,known:7,missing:0,used:2,build:'other',already:true});
  assert.equal(listLine('ORLA_PIPELINES_IMPORTED total=1 added=0 known=0 missing=1 used=0 build=unknown already=0').build,'unknown');
  assert.deepEqual(listLine('ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=1 skipped_invalid=0 bytes=900'),{kind:'exported',entries:5,used:2,skippedBad:1,skippedInvalid:0,bytes:900});
  assert.deepEqual(listLine('ORLA_PIPELINES_ERROR list_invalid'),{kind:'error',code:'list_invalid'});
  assert.deepEqual(listLine('PROGRESS import 5 9'),{kind:'progress',done:5,total:9});
  for(const bad of [
    'ORLA_PIPELINES_IMPORTED total=-1 added=0 known=0 missing=0 used=0 build=same already=0',
    'ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=same already=0 extra=1',
    'ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=maybe already=0',
    'ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=2 used=4 build=same already=0',
    'ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=same already=2',
    'ORLA_PIPELINES_IMPORTED total=99999999999999999999 added=0 known=0 missing=0 used=0 build=same already=0',
    'ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=1 skipped_invalid=0',
    'ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=1 skipped_invalid=0 bytes=-9',
    'ORLA_PIPELINES_ERROR something_else','ORLA_PIPELINES_ERROR','ORLA_PIPELINES_ERROR list_invalid now',
    'PROGRESS import 9 5','PROGRESS import -1 5','PROGRESS import 1 2 3','PROGRESS warm 1 2','',' ORLA_PIPELINES_ERROR list_io',
  ])assert.equal(listLine(bad),null,bad);
  for(const code of ['list_invalid','list_version','list_too_large','list_missing','list_path','list_empty','list_io','game_missing','shipped_failed'])assert.equal(listLine('ORLA_PIPELINES_ERROR '+code).code,code);
});
// The same literal lines as the engine's tests: apps/orla/src/warm/list.rs (lines_for_the_launcher_are_the_ones_it_parses,
// every_refusal_code_is_one_the_launcher_knows), apps/orla/src/launcher/aurora/lists.rs and aurora.rs (list_lines_as_aurora_writes_them).
// A change on one side fails the other.
test('pipeline list lines are the ones the engine prints',()=>{
  assert.deepEqual(listLine('ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=same already=0'),{kind:'imported',total:10,added:6,known:3,missing:1,used:4,build:'same',already:false});
  assert.deepEqual(listLine('ORLA_PIPELINES_IMPORTED total=7 added=0 known=7 missing=0 used=2 build=unknown already=1'),{kind:'imported',total:7,added:0,known:7,missing:0,used:2,build:'unknown',already:true});
  assert.deepEqual(listLine('ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=1 skipped_invalid=0 bytes=900'),{kind:'exported',entries:5,used:2,skippedBad:1,skippedInvalid:0,bytes:900});
  assert.deepEqual(listLine('ORLA_PIPELINES_ERROR list_invalid'),{kind:'error',code:'list_invalid'});
  assert.deepEqual(listLine('ORLA_PIPELINES_ERROR shipped_failed'),{kind:'error',code:'shipped_failed'});
  assert.deepEqual(listLine('PROGRESS import 5 9'),{kind:'progress',done:5,total:9});
  const config=validate({...defaults});
  const lines=(stage,files)=>makeRequest(config,stage,files).split('\n');
  assert.ok(lines('import',{list:'C:\\lists\\a.orlalist'}).includes(String.raw`list = "C:\\lists\\a.orlalist"`));
  assert.ok(lines('prepare',{shipped:'C:\\pkg\\orla-pipelines.orlalist'}).includes(String.raw`shipped_list = "C:\\pkg\\orla-pipelines.orlalist"`));
  assert.ok(lines('import',{list:'C:\\lists\\a.orlalist'}).includes('stage = "import"'));
});
test('presence text and game path with a DEL or other control character are refused before the request is written',()=>{
  assert.throws(()=>validate({...defaults,details:'a\u007fb'}),/invalid_presence/);
  assert.throws(()=>validate({...defaults,presence_state:'a\u0085b'}),/invalid_presence/);
  assert.throws(()=>validate({...defaults,game:'P:\\games\u007f\\game_scarlett_master.exe'}),/invalid_game/);
});
