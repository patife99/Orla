const {test}=require('node:test'),assert=require('node:assert/strict');
const {validate,makeRequest,launchConfig,defaults,canContinueWarmup,continuation,warmProgress,resumedProgress}=require('./engine');
test('incompatible graphics settings are rejected before launching',()=>{
  assert.throws(()=>validate({...defaults,upscaler:'Jogo',framegen:true}),/fg_requires_fsr/);
  assert.throws(()=>validate({...defaults,cap:240}),/invalid_config/);
  assert.throws(()=>validate({...defaults,language:'fr'}),/invalid_config/);
  assert.throws(()=>validate({...defaults,command:'calc.exe'}),/invalid_config/);
});
test('request keeps game paths quoted and forwards real options and locale',()=>{
  const game=process.platform==='win32'?'P:\\My game\\game_scarlett_master.exe':'/tmp/My game/game_scarlett_master.exe';
  const config=validate({...defaults,game,language:'en',hud:false,cap:60});
  const request=makeRequest(config,'resolve');assert.match(request,/language = "en"/);assert.match(request,/hud = false/);assert.match(request,/cap = 60/);
  const pathLine=request.split('\n').find(s=>s.startsWith('game = '));assert.equal(JSON.parse(pathLine.slice(7)),config.game);
  assert.throws(()=>validate({...defaults,game:'P:\\cmd.exe'}),/invalid_game/);
  assert.throws(()=>validate({...defaults,details:'line\nbreak'}),/invalid_presence/);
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
