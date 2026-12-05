'use strict';
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const {spawn}=require('node:child_process'),readline=require('node:readline');
const root=path.resolve(__dirname,'../..');
const home=path.resolve(process.env.ORLA_HOME||path.join(root,'../Orla-runtime/user'));
const launches=path.join(home,'launches');
const engine=path.resolve(process.env.ORLA_ENGINE||path.join(root,'../Orla-runtime/bin/Orla.exe'));
const logoUrl='https://www.rockstargames.com/VI/_next/static/media/poster_logo.0m-7c805zusl7.png?akim=1&imwidth=640';
const defaults={game:'',profile:'Portwatch',upscaler:'FSR 4',quality:'Quality',output:'3840x2160',allow_early_start:false,cap:0,framegen:false,raytracing:false,motion_blur:false,reuse_texture_mips:false,memory_max:false,hud:true,loading:true,presence:true,prepare:true,warmup:'full',key_menu:'F1',key_mouse:'F2',key_hud:'F3',key_help:'F4',borderless:false,skip_intro:false,details:'Em Leonida',presence_state:'Modo história',language:'pt-BR'};
const hotkeyFields=['key_menu','key_mouse','key_hud','key_help'];
const hotkeys=['F1','F2','F3','F4','F5','F10','Insert','Home','End'];
defaults.warm_workers=0;
const maxWarmWorkers=Math.min(require('node:os').availableParallelism(),32);
class ApiError extends Error {constructor(code,status=400){super(code);this.code=code;this.status=status;}}
function counts(done,total){
  if(!Number.isSafeInteger(done)||!Number.isSafeInteger(total)||done<0||done>total)return null;
  return {done,total,target:Math.ceil(total/2)};
}
function warmProgress(text){
  const match=/^PROGRESS warm (\d+) (\d+) (\d+) (\d+) (\d+)$/.exec(text);
  if(!match)return null;
  const [done,total,cached,compiled,elapsed]=match.slice(1).map(Number);
  if(!counts(done,total)||![cached,compiled,elapsed].every(Number.isSafeInteger)||cached+compiled!==done)return null;
  return {stage:'warm',done,total,cached,compiled,elapsed,shaders:null};
}
function continuation(r){
  const shaders=counts(r?.shaderCounts?.done,r?.shaderCounts?.total);
  const p=r?.progress;
  const pipelines=p?.stage==='warm'?counts(p.done,p.total):null;
  const allowed=r?.config?.allow_early_start===true&&r.action==='run'&&r.status==='running'&&r.stage==='warm'&&!r.continuationRequested
    &&!!shaders&&shaders.done>=shaders.target&&!!pipelines&&pipelines.done>=pipelines.target&&pipelines.done<pipelines.total;
  return {shaders,pipelines,allowed};
}
function canContinueWarmup(r){return continuation(r).allowed;}
function resumedProgress(base,batch){
  if(!batch)return null;
  const offset=base?.done??0;
  return counts(offset+batch.done,offset+batch.total);
}
function validate(value){
  if(!value||typeof value!=='object'||Array.isArray(value)||Object.keys(value).some(k=>!(k in defaults)))throw new ApiError('invalid_config');
  const out={...defaults,...value};
  if(value.warmup===undefined&&value.prepare===false)out.warmup='background';
  if(!['full','half','startup','background'].includes(out.warmup))throw new ApiError('invalid_config');
  if(!Number.isInteger(out.warm_workers)||out.warm_workers<0||out.warm_workers>maxWarmWorkers)throw new ApiError('invalid_workers');
  if(hotkeyFields.some(k=>!hotkeys.includes(out[k]))||new Set(hotkeyFields.map(k=>out[k])).size!==hotkeyFields.length)throw new ApiError('invalid_hotkeys');
  const enums={profile:['Equilíbrio','Fluidez','Imagem','Portwatch','Personalizado'],upscaler:['FSR 4','FSR 3.1','Jogo'],quality:['Quality','Balanced','Performance'],output:['auto','1280x720','1664x936','1920x1080','2560x1440','3840x2160'],cap:[0,30,60],language:['pt-BR','en']};
  for(const [k,v]of Object.entries(enums))if(!v.includes(out[k]))throw new ApiError('invalid_config');
  for(const k of ['framegen','raytracing','motion_blur','allow_early_start','reuse_texture_mips','memory_max','hud','loading','presence','prepare','borderless','skip_intro'])if(typeof out[k]!=='boolean')throw new ApiError('invalid_config');
  out.prepare=out.warmup!=='background';
  for(const k of ['details','presence_state'])if(typeof out[k]!=='string'||out[k].length>100||/[\r\n\0]/.test(out[k]))throw new ApiError('invalid_presence');
  if(typeof out.game!=='string'||out.game.length>1024||/[\r\n\0]/.test(out.game))throw new ApiError('invalid_game');
  if(out.game){out.game=path.resolve(out.game);if(path.basename(out.game).toLowerCase()!=='game_scarlett_master.exe')throw new ApiError('invalid_game');}
  if(out.framegen&&out.upscaler==='Jogo')throw new ApiError('fg_requires_fsr');
  if(out.profile==='Portwatch'&&(out.framegen||!['auto','3840x2160'].includes(out.output)||out.quality!=='Quality'||out.upscaler==='Jogo'||out.cap!==0))out.profile='Personalizado';
  if(out.profile==='Portwatch'&&out.output==='auto')out.output='3840x2160';
  return out;
}
function discoverGame(){try{const games=process.env.ORLA_GAME_ROOT||path.resolve(root,'../games');for(const d of fs.readdirSync(games,{withFileTypes:true})){if(d.isDirectory()){const p=path.join(games,d.name,'game_scarlett_master.exe');if(fs.existsSync(p))return p;}}}catch{}return '';}
function writeJson(file,value){fs.writeFileSync(file+'.tmp',JSON.stringify(value,null,2));fs.renameSync(file+'.tmp',file);}
function launchConfig(config,stage){return stage==='run'?{...config,prepare:true,warmup:'full'}:{...config};}
function makeRequest(config,stage){config=launchConfig(config,stage);const keys=['game','upscaler','quality','output','allow_early_start','cap','framegen','raytracing','motion_blur','reuse_texture_mips','memory_max','hud','loading','presence','prepare','warmup','warm_workers',...hotkeyFields,'borderless','skip_intro','details','presence_state','language'];return Object.entries({stage,...Object.fromEntries(keys.map(k=>[k,config[k]]))}).map(([k,v])=>`${k} = ${JSON.stringify(v)}`).join('\n')+'\n';}
function createBridge(){
  fs.mkdirSync(launches,{recursive:true});let config={...defaults,game:discoverGame()};const configFile=path.join(home,'aurora.json');
  try{config=validate(JSON.parse(fs.readFileSync(configFile,'utf8')));}catch(error){if(error.code!=='ENOENT')fs.appendFileSync(path.join(home,'launcher-errors.log'),`${new Date().toISOString()} aurora.json: ${error.message}\n`);}
  let active=null,last=null;
  for(const d of fs.readdirSync(launches,{withFileTypes:true}).filter(d=>d.isDirectory())){try{const file=path.join(launches,d.name,'run.json'),run=JSON.parse(fs.readFileSync(file,'utf8'));if(['launching','running','cancelling'].includes(run.status)){run.status='interrupted';run.note='launcher_restarted';writeJson(file,run);}}catch{}}
  function history(){return fs.readdirSync(launches,{withFileTypes:true}).filter(d=>d.isDirectory()).map(d=>{try{return JSON.parse(fs.readFileSync(path.join(launches,d.name,'run.json'),'utf8'));}catch{return null;}}).filter(Boolean).sort((a,b)=>b.started.localeCompare(a.started)).slice(0,30);}
  function save(r){writeJson(path.join(launches,r.id,'run.json'),r);}
  function snapshot(){const gameExists=!!config.game&&fs.existsSync(config.game),engineExists=fs.existsSync(engine);return {config,limits:{warmWorkers:maxWarmWorkers},active:active?{...active.record,continuation:continuation(active.record)}:null,last,history:history(),home,engine:{exists:engineExists,path:engine,modified:engineExists?fs.statSync(engine).mtime.toISOString():null},gameExists,presenceAvailable:gameExists&&fs.existsSync(path.join(path.dirname(config.game),'GTA6-RichPresence.exe')),logoUrl};}
  function line(text,r){
    if(text.startsWith('ORLA_SHADERS_READY ')){
      const parsed=/^ORLA_SHADERS_READY (\d+) (\d+)$/.exec(text);
      if(parsed&&['checking','shaders'].includes(r.stage)){r.shaderCounts=counts(Number(parsed[1]),Number(parsed[2]));save(r);}
      return;
    }
    if(text.startsWith('ORLA_BACKGROUND_BASE ')){
      const parsed=/^ORLA_BACKGROUND_BASE (\d+) (\d+)$/.exec(text);
      if(parsed){r.background??={};r.background.base=counts(Number(parsed[1]),Number(parsed[2]));save(r);}return;
    }
    if(text.startsWith('ORLA_BACKGROUND_CHILD ')){r.background={...r.background,status:'running',pid:Number(text.slice(22).trim()),progress:null};save(r);return;}
    if(text.startsWith('ORLA_BACKGROUND_STATUS ')){r.background??={};r.background.status=text.slice(23).trim();save(r);return;}
    if(text.startsWith('ORLA_BACKGROUND_PROGRESS ')){
      const batch=warmProgress('PROGRESS warm '+text.slice(25));
      if(batch){r.background??={status:'running'};r.background.batch=batch;r.background.progress=resumedProgress(r.background.base,batch);}return;
    }
    if(text.startsWith('ORLA_WARMUP ')){r.warmup=text.slice(12).trim();save(r);return;}
    if(text.startsWith('CACHE_STATUS ')){
      const counters=/\b(shaders_count|known_total|known_missing|known_unavailable|known_quarantined|used_total|used_missing)=(\d+)/g;
      r.cacheStatus=Object.fromEntries([...text.matchAll(counters)].map(m=>[m[1],Number(m[2])]));
      r.cacheBeforeWarmup??=r.cacheStatus;
      save(r);
      return;
    }
    if(/^ORLA_PRELOAD_VERIFIED shaders=\d+ pending_pipelines=0$/.test(text)){
      r.preloadVerified=true;
      save(r);
      return;
    }
    if(text.startsWith('ORLA_PRESENCE ')){const [,state,pid]=text.split(' ');if(['companion_started','unavailable'].includes(state)){r.presence=state;r.companionPid=pid?Number(pid):null;save(r);}return;}
    if(text.startsWith('ORLA_STAGE ')){r.stage=text.slice(11).trim();r.progress=null;save(r);}
    else if(text.startsWith('ORLA_CHILD ')){const [,stage,pid]=text.split(' ');r.childPid=Number(pid);r.stage=stage;save(r);}
    else if(text.startsWith('ORLA_EVIDENCE ')){r.evidence=text.slice(14).trim();save(r);}
    else if(text.startsWith('ORLA_PROCESS_SESSION ')){const match=/^ORLA_PROCESS_SESSION (\d+) (.+)$/.exec(text);if(match){r.sessions??=[];if(!r.sessions.some(s=>s.pid===Number(match[1])))r.sessions.push({pid:Number(match[1]),directory:match[2]});save(r);}}
    else if(text.startsWith('PROGRESS warm ')&&r.stage==='warm'){
      const next=warmProgress(text);
      if(next)r.progress=next;
    }else if(text.startsWith('PROGRESS shaders ')&&r.stage==='shaders'){
      const parsed=/^PROGRESS shaders (\d+) (\d+) (\d+) (\d+)$/.exec(text);
      if(parsed){const [done,total,shaders,elapsed]=parsed.slice(1).map(Number);if(counts(done,total)&&[shaders,elapsed].every(Number.isSafeInteger))r.progress={stage:'shaders',done,total,shaders,elapsed};}
    }
    if(/Rich Presence companion started/.test(text)){r.presence='companion_started';save(r);}
    if(/Rich Presence unavailable/.test(text)){r.presence='unavailable';save(r);}
  }
  function start(stage){
    if(!['run','prepare','warm','resolve'].includes(stage))throw new ApiError('invalid_action');if(active)throw new ApiError('already_running',409);
    if(!fs.existsSync(engine))throw new ApiError('engine_missing',409);if(!config.game||!fs.existsSync(config.game))throw new ApiError('game_missing',409);
    const id=new Date().toISOString().replace(/[:.]/g,'-')+'-'+crypto.randomBytes(3).toString('hex'),dir=path.join(launches,id);fs.mkdirSync(dir);
    const effectiveConfig=launchConfig(config,stage);
    const request=path.join(dir,'request.toml');fs.writeFileSync(request,makeRequest(effectiveConfig,stage));
    const record={id,launcher:require('./ui-build'),started:new Date().toISOString(),action:stage,status:'launching',stage:'starting',config:effectiveConfig,directory:dir,presence:config.presence?'waiting':'off',progress:null,exitCode:null};save(record);
    const out=fs.openSync(path.join(dir,'stdout.log'),'a'),err=fs.openSync(path.join(dir,'stderr.log'),'a');
    const env={...process.env};for(const k of Object.keys(env))if(k.startsWith('ORLA_')||k.startsWith('ORLA_'))delete env[k];
    Object.assign(env,{ORLA_HOME:home,ORLA_LAUNCH_ID:id,ORLA_LOG:'info',ORLA_CACHE_DIR:path.join(home,'cache'),ORLA_DATA_DIR:path.join(home,'data')});
    const child=spawn(engine,['aurora','--request',request],{cwd:home,env,windowsHide:true,stdio:['ignore','pipe','pipe']});active={child,record};let finished=false;
    const finish=(code,signal,error)=>{if(finished)return;finished=true;record.ended=new Date().toISOString();record.exitCode=code;record.signal=signal||null;record.status=record.status==='cancelling'?'cancelled':error?'failed':code===0?'completed':'failed';record.error=error?.message||null;record.presence='off';save(record);fs.closeSync(out);fs.closeSync(err);last=record;active=null;};
    child.on('spawn',()=>{record.pid=child.pid;record.status='running';save(record);});
    for(const [stream,fd]of [[child.stdout,out],[child.stderr,err]]){stream.on('data',chunk=>{try{fs.writeSync(fd,chunk);}catch(e){record.logError=e.message;}});readline.createInterface({input:stream}).on('line',text=>line(text,record));}
    child.once('error',e=>finish(null,null,e));child.once('close',(code,signal)=>finish(code,signal));return record;
  }
  function stop(){if(!active)throw new ApiError('not_running',409);if(!active.child.pid)throw new ApiError('still_starting',409);active.record.status='cancelling';save(active.record);spawn(path.join(process.env.SystemRoot||'C:\\Windows','System32','taskkill.exe'),['/PID',String(active.child.pid),'/T','/F'],{windowsHide:true,stdio:'ignore'}).on('error',()=>active?.child.kill());return active.record;}
  function continueWarmup(){
    if(!canContinueWarmup(active?.record))throw new ApiError('continue_not_ready',409);
    const r=active.record;
    fs.writeFileSync(path.join(launches,r.id,'continue-warmup'),'continue\n',{flag:'wx'});
    r.continueCounts=continuation(r);r.continuationRequested=true;r.continueRequestedAt=new Date().toISOString();save(r);return r;
  }
  async function logo(){const target=path.join(home,'assets','gta-vi-logo.png');if(!fs.existsSync(target)){fs.mkdirSync(path.dirname(target),{recursive:true});const r=await fetch(logoUrl,{signal:AbortSignal.timeout(15000)});if(!r.ok)throw new ApiError('logo_unavailable',502);const b=Buffer.from(await r.arrayBuffer());if(!b.subarray(0,8).equals(Buffer.from([137,80,78,71,13,10,26,10])))throw new ApiError('logo_unavailable',502);fs.writeFileSync(target,b);}return fs.readFileSync(target);}
  function known(id){if(typeof id!=='string'||!history().some(r=>r.id===id))throw new ApiError('session_missing',404);return path.join(launches,id);}
  function openLogs(id){const dir=id?known(id):launches;spawn(path.join(process.env.SystemRoot||'C:\\Windows','explorer.exe'),[dir],{windowsHide:true,stdio:'ignore'}).on('error',()=>{});return {opened:true};}
  function readLog(id){const dir=known(id);let text='';for(const file of ['stdout.log','stderr.log']){const p=path.join(dir,file);if(!fs.existsSync(p))continue;const fd=fs.openSync(p,'r');try{const size=fs.fstatSync(fd).size,b=Buffer.alloc(Math.min(size,20000));fs.readSync(fd,b,0,b.length,Math.max(0,size-b.length));text+=`\n--- ${file} ---\n`+b.toString('utf8');}finally{fs.closeSync(fd);}}return {text};}
  return {snapshot,saveConfig(value){config=validate(value);writeJson(configFile,config);return config;},start,stop,continueWarmup,logo,openLogs,readLog,home,shutdown(){if(active?.child.pid)try{stop();}catch{}}};
}
module.exports={createBridge,validate,makeRequest,launchConfig,defaults,ApiError,canContinueWarmup,continuation,warmProgress,resumedProgress};
