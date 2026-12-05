'use strict';
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const {spawn}=require('node:child_process'),readline=require('node:readline');
const {DRAW_DISTANCES,checkExtra}=require('./tweaks');
const radeon=require('./radeon');
const root=path.resolve(__dirname,'../..');
const home=path.resolve(process.env.ORLA_HOME||path.join(root,'../Orla-runtime/user'));
const launches=path.join(home,'launches');
const engine=path.resolve(process.env.ORLA_ENGINE||path.join(root,'../Orla-runtime/bin/Orla.exe'));
const measuring=process.env.ORLA_ENGINE_DIAG?path.resolve(process.env.ORLA_ENGINE_DIAG):null;
// The pipeline list the package may carry; read here only and never handed to the engine's environment.
const shippedList=path.resolve(process.env.ORLA_PIPELINE_LIST_FILE||path.join(root,'target','pipelines','orla-pipelines.orlalist'));
const LIST_ACTIONS=['export','import'],LIST_STAGES=['run','prepare','warm'],LIST_MAX=64*1024*1024,LIST_PATH_MAX=1024,LIST_EXTENSION='.orlalist';
const LIST_ERRORS=['list_invalid','list_version','list_too_large','list_missing','list_path','list_empty','list_io','game_missing','shipped_failed'];
const logoUrl='https://www.rockstargames.com/VI/_next/static/media/poster_logo.0m-7c805zusl7.png?akim=1&imwidth=640';
const defaults={game:'',profile:'Portwatch',upscaler:'FSR 4',quality:'Quality',output:'3840x2160',allow_early_start:false,cap:0,framegen:false,raytracing:false,motion_blur:false,reuse_texture_mips:false,memory_max:false,smooth:false,experimental:false,hot:false,draw_distance:'console',extra:'',close_radeon:true,use_shipped_list:true,welcomed:false,hud:'simple',loading:true,presence:true,prepare:true,warmup:'full',key_menu:'F1',key_mouse:'F2',key_hud:'F3',key_help:'F4',borderless:false,skip_intro:false,details:'Em Leonida',presence_state:'Modo história',language:'pt-BR'};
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
// The supervisor's line about what Windows can still commit (apps/orla/src/launcher/pagefile.rs, commit_line).
const COMMIT_ADVICE=['enough','unknown','restart','enlarge','busy','free_disk','grows'];
const COMMIT_FIELDS={limit_mb:'limitMb',available_mb:'availableMb',pagefile_mb:'pagefileMb',configured_mb:'configuredMb',configured_max_mb:'configuredMaxMb',managed:'managed',free_mb:'freeMb',need_mb:'needMb'};
const COMMIT_NOTICES=['restart','enlarge','busy','free_disk'];
function commitLine(text){
  const match=/^ORLA_COMMIT advice=([a-z_]+)((?: [a-z_]+=\d{1,15})+)$/.exec(text);
  if(!match||!COMMIT_ADVICE.includes(match[1]))return null;
  const out={advice:match[1]};
  for(const pair of match[2].trim().split(' ')){
    const [key,value]=pair.split('='),name=COMMIT_FIELDS[key];
    if(!name||name in out)return null;
    out[name]=Number(value);
  }
  if(Object.keys(out).length!==9||out.managed>1)return null;
  return {...out,managed:out.managed===1};
}
// What the player is told about a launch: virtual memory short for a long session, Radeon Software left open.
function launchNotices(r){
  const notices=[],c=r?.commit;
  if(c&&COMMIT_NOTICES.includes(c.advice)&&Number.isSafeInteger(c.availableMb)&&Number.isSafeInteger(c.needMb))notices.push({key:'commit_'+c.advice,free:Math.floor(c.availableMb/1024),need:Math.round(c.needMb/1024)});
  const refused=Array.isArray(r?.radeon?.refused)?r.radeon.refused.map(x=>x?.image).filter(i=>radeon.IMAGES.includes(i)):[];
  if(refused.length)notices.push({key:'radeonRefused',names:[...new Set(refused)].join(', ')});
  return notices;
}
const HUD_CHOICES=['simple','complete','off'];
function plainText(value,max){return typeof value==='string'&&value.length<=max&&!/[\p{Cc}\p{Cs}]/u.test(value);}
function validate(value){
  if(!value||typeof value!=='object'||Array.isArray(value)||Object.keys(value).some(k=>!(k in defaults)))throw new ApiError('invalid_config');
  const out={...defaults,...value};
  if(typeof out.hud==='boolean')out.hud=out.hud?'simple':'off';
  if(value.warmup===undefined&&value.prepare===false)out.warmup='background';
  if(!['full','half','startup','background'].includes(out.warmup))throw new ApiError('invalid_config');
  if(!Number.isInteger(out.warm_workers)||out.warm_workers<0||out.warm_workers>maxWarmWorkers)throw new ApiError('invalid_workers');
  if(hotkeyFields.some(k=>!hotkeys.includes(out[k]))||new Set(hotkeyFields.map(k=>out[k])).size!==hotkeyFields.length)throw new ApiError('invalid_hotkeys');
  const enums={profile:['Equilíbrio','Fluidez','Imagem','Portwatch','Personalizado'],upscaler:['FSR 4','FSR 3.1','Jogo'],quality:['Quality','Balanced','Performance'],output:['auto','1280x720','1664x936','1920x1080','2560x1440','3840x2160'],cap:[0,30,60],language:['pt-BR','en'],draw_distance:DRAW_DISTANCES,hud:HUD_CHOICES};
  for(const [k,v]of Object.entries(enums))if(!v.includes(out[k]))throw new ApiError('invalid_config');
  for(const k of ['framegen','raytracing','motion_blur','allow_early_start','reuse_texture_mips','memory_max','smooth','experimental','hot','close_radeon','use_shipped_list','welcomed','loading','presence','prepare','borderless','skip_intro'])if(typeof out[k]!=='boolean')throw new ApiError('invalid_config');
  const extra=checkExtra(out.extra);if(!extra.ok)throw new ApiError(extra.code);out.extra=extra.text;
  out.prepare=out.warmup!=='background';
  for(const k of ['details','presence_state'])if(!plainText(out[k],100))throw new ApiError('invalid_presence');
  if(!plainText(out.game,1024))throw new ApiError('invalid_game');
  if(out.game){out.game=path.resolve(out.game);if(path.basename(out.game).toLowerCase()!=='game_scarlett_master.exe')throw new ApiError('invalid_game');}
  if(out.framegen&&out.upscaler==='Jogo')throw new ApiError('fg_requires_fsr');
  if(out.profile==='Portwatch'&&(out.framegen||!['auto','3840x2160'].includes(out.output)||out.quality!=='Quality'||out.upscaler==='Jogo'||out.cap!==0||out.draw_distance!=='console'||out.extra!==''))out.profile='Personalizado';
  if(out.profile==='Portwatch'&&out.output==='auto')out.output='3840x2160';
  return out;
}
// Reads a saved config field by field: an extra that is no longer allowed becomes empty and an unknown draw distance or panel choice takes its default, so one stale field never costs the player the other settings.
function loadConfig(saved){
  const dropped=[];
  if(!saved||typeof saved!=='object'||Array.isArray(saved))return {config:validate(saved),dropped};
  const value={...saved};
  if('extra' in value){const extra=checkExtra(value.extra);if(!extra.ok){dropped.push(`extra dropped (${extra.code})`);value.extra='';}}
  if('draw_distance' in value&&!DRAW_DISTANCES.includes(value.draw_distance)){dropped.push('draw_distance dropped (unknown value)');value.draw_distance=defaults.draw_distance;}
  if('hud' in value&&typeof value.hud!=='boolean'&&!HUD_CHOICES.includes(value.hud)){dropped.push('hud dropped (unknown value)');value.hud=defaults.hud;}
  for(const k of ['details','presence_state'])if(k in value&&!plainText(value[k],100)){dropped.push(k+' dropped (invalid text)');value[k]=defaults[k];}
  if('game' in value&&!plainText(value.game,1024)){dropped.push('game dropped (invalid text)');value.game='';}
  return {config:validate(value),dropped};
}
// The form written to aurora.json: an older Aurora still reads it (the FPS panel as a boolean unless it is the complete one, and no use_shipped_list while it has its default).
function storedForm(config){
  const {use_shipped_list,...rest}=config;
  const hud=config.hud==='simple'?true:config.hud==='off'?false:config.hud;
  return use_shipped_list===defaults.use_shipped_list?{...rest,hud}:{...rest,hud,use_shipped_list};
}
function discoverGame(){try{const games=process.env.ORLA_GAME_ROOT||path.resolve(root,'../games');for(const d of fs.readdirSync(games,{withFileTypes:true})){if(d.isDirectory()){const p=path.join(games,d.name,'game_scarlett_master.exe');if(fs.existsSync(p))return p;}}}catch{}return '';}
function writeJson(file,value){fs.writeFileSync(file+'.tmp',JSON.stringify(value,null,2));fs.renameSync(file+'.tmp',file);}
function launchConfig(config,stage){return stage==='run'?{...config,prepare:true,warmup:'full'}:{...config};}
function makeRequest(config,stage,files={}){config=launchConfig(config,stage);const keys=['game','upscaler','quality','output','allow_early_start','cap','framegen','raytracing','motion_blur','reuse_texture_mips','memory_max','smooth','experimental','hot','draw_distance','extra','hud','loading','presence','prepare','warmup','warm_workers',...hotkeyFields,'borderless','skip_intro','details','presence_state','language'];const extra={};if(LIST_ACTIONS.includes(stage)&&files.list)extra.list=files.list;if(LIST_STAGES.includes(stage)&&files.shipped)extra.shipped_list=files.shipped;return Object.entries({stage,...Object.fromEntries(keys.map(k=>[k,config[k]])),...extra}).map(([k,v])=>`${k} = ${JSON.stringify(v)}`).join('\n')+'\n';}
// The path the request carries, as the engine checks it (apps/orla/src/launcher/aurora/lists.rs, checked_list): at most 1024 characters
// after resolving, no control characters (Unicode Cc, as Rust's char::is_control) and no lone surrogates (TOML cannot carry them), absolute, .orlalist.
// Anything the engine would refuse makes it refuse the whole request, so it never leaves here. Returns the resolved path, or null.
function listPathShape(file){
  if(typeof file!=='string'||!file.length||file.length>LIST_PATH_MAX||/[\p{Cc}\p{Cs}]/u.test(file)||!path.isAbsolute(file))return null;
  const full=path.resolve(file);
  return full.length<=LIST_PATH_MAX&&path.extname(file).toLowerCase()===LIST_EXTENSION&&path.extname(full).toLowerCase()===LIST_EXTENSION?full:null;
}
// The included list a run, prepare or warm request carries: only when the setting is on and the file is there with a path the engine takes.
function includedList(config,stage,file=shippedList,exists=fs.existsSync){
  return config.use_shipped_list&&LIST_STAGES.includes(stage)&&exists(file)?listPathShape(file)||'':'';
}
// A list path the player chose, checked before the engine sees it. Import needs a plain existing file; export needs an existing folder.
function checkListPath(file,action,fsApi=fs){
  const full=listPathShape(file);
  if(!full)throw new ApiError('list_path');
  if(action==='import'){
    let info;try{info=fsApi.lstatSync(full);}catch{throw new ApiError('list_missing');}
    if(info.isSymbolicLink()||!info.isFile())throw new ApiError('list_missing');
    if(info.size>LIST_MAX)throw new ApiError('list_too_large');
    return full;
  }
  let parent;try{parent=fsApi.statSync(path.dirname(full));}catch{throw new ApiError('list_path');}
  if(!parent.isDirectory())throw new ApiError('list_path');
  let existing=null;try{existing=fsApi.lstatSync(full);}catch(error){if(error?.code!=='ENOENT')throw new ApiError('list_path');}
  if(existing&&(existing.isSymbolicLink()||!existing.isFile()))throw new ApiError('list_path');
  return full;
}
// The lines the engine prints about a pipeline list (apps/orla/src/warm/list.rs). Anything that does not match exactly is ignored.
const whole=value=>{const n=Number(value);return Number.isSafeInteger(n)?n:null;};
function listLine(text){
  let m=/^ORLA_PIPELINES_IMPORTED total=(\d+) added=(\d+) known=(\d+) missing=(\d+) used=(\d+) build=(same|other|unknown) already=([01])$/.exec(text);
  if(m){
    const [total,added,known,missing,used]=m.slice(1,6).map(whole);
    if([total,added,known,missing,used].includes(null)||added+known+missing!==total)return null;
    return {kind:'imported',total,added,known,missing,used,build:m[6],already:m[7]==='1'};
  }
  m=/^ORLA_PIPELINES_EXPORTED entries=(\d+) used=(\d+) skipped_bad=(\d+) skipped_invalid=(\d+) bytes=(\d+)$/.exec(text);
  if(m){
    const [entries,used,skippedBad,skippedInvalid,bytes]=m.slice(1).map(whole);
    return [entries,used,skippedBad,skippedInvalid,bytes].includes(null)?null:{kind:'exported',entries,used,skippedBad,skippedInvalid,bytes};
  }
  m=/^ORLA_PIPELINES_ERROR ([a-z_]+)$/.exec(text);
  if(m)return LIST_ERRORS.includes(m[1])?{kind:'error',code:m[1]}:null;
  m=/^PROGRESS import (\d+) (\d+)$/.exec(text);
  if(m){const [done,total]=m.slice(1).map(whole);return counts(done,total)?{kind:'progress',done,total}:null;}
  return null;
}
// The normal engine plays; the measuring engine runs only the play stage with "Medir o desempenho" on.
function pickEngine({normal,measuring,stage,hot,exists}){
  if(!hot||stage!=='run'||!measuring)return {path:normal,kind:'normal',fallback:false};
  if(exists(measuring))return {path:measuring,kind:'measuring',fallback:false};
  return {path:normal,kind:'normal',fallback:true};
}
function createBridge({closeRadeon=radeon.closeRadeon,spawnImpl=spawn}={}){
  fs.mkdirSync(launches,{recursive:true});let config={...defaults,game:discoverGame()};const configFile=path.join(home,'aurora.json');
  try{const loaded=loadConfig(JSON.parse(fs.readFileSync(configFile,'utf8')));config=loaded.config;for(const line of loaded.dropped)fs.appendFileSync(path.join(home,'launcher-errors.log'),`${new Date().toISOString()} aurora.json: ${line}
`);}catch(error){if(error.code!=='ENOENT')fs.appendFileSync(path.join(home,'launcher-errors.log'),`${new Date().toISOString()} aurora.json: ${error.message}\n`);}
  let active=null,last=null;
  for(const d of fs.readdirSync(launches,{withFileTypes:true}).filter(d=>d.isDirectory())){try{const file=path.join(launches,d.name,'run.json'),run=JSON.parse(fs.readFileSync(file,'utf8'));if(['launching','running','cancelling'].includes(run.status)){run.status='interrupted';run.note='launcher_restarted';writeJson(file,run);}}catch{}}
  function history(){return fs.readdirSync(launches,{withFileTypes:true}).filter(d=>d.isDirectory()).map(d=>{try{return JSON.parse(fs.readFileSync(path.join(launches,d.name,'run.json'),'utf8'));}catch{return null;}}).filter(Boolean).sort((a,b)=>b.started.localeCompare(a.started)).slice(0,30);}
  function save(r){writeJson(path.join(launches,r.id,'run.json'),r);}
  // The Radeon Software background processes hold card memory beside the game: closed at every game start, by the user's setting, never elevated.
  function closeRadeonFor(record){
    record.radeon={status:'closing'};save(record);
    let pending;try{pending=Promise.resolve(closeRadeon());}catch(error){pending=Promise.reject(error);}
    pending.then(report=>{record.radeon={status:'done',...report};},error=>{record.radeon={status:'failed',message:String(error?.message??error).slice(0,200)};}).then(()=>{try{save(record);}catch(error){record.logError=error.message;}});
  }
  function snapshot(){const gameExists=!!config.game&&fs.existsSync(config.game),engineExists=fs.existsSync(engine);return {config,limits:{warmWorkers:maxWarmWorkers},active:active?{...active.record,continuation:continuation(active.record),notices:launchNotices(active.record)}:null,last:last?{...last,notices:launchNotices(last)}:null,history:history(),pipelineList:{shipped:!!listPathShape(shippedList)&&fs.existsSync(shippedList)},home,engine:{exists:engineExists,path:engine,modified:engineExists?fs.statSync(engine).mtime.toISOString():null,measuring:{configured:!!measuring,exists:!!measuring&&fs.existsSync(measuring)}},gameExists,presenceAvailable:gameExists&&fs.existsSync(path.join(path.dirname(config.game),'GTA6-RichPresence.exe')),logoUrl};}
  function line(text,r){
    if(text.startsWith('ORLA_COMMIT ')){const commit=commitLine(text);if(commit&&!r.commit){r.commit=commit;save(r);}return;}
    if(text.startsWith('ORLA_PIPELINES_')||text.startsWith('PROGRESS import ')){
      const found=listLine(text);
      if(found?.kind==='error'){r.pipelineError=found.code;save(r);}
      else if(found?.kind==='progress'){if(r.stage==='import')r.progress={stage:'import',done:found.done,total:found.total,shaders:null};}
      else if(found){const {kind,...result}=found;r.pipelineList={kind,...result};save(r);}
      return;
    }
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
  function launch(stage,files={},listInfo=null){
    if(active)throw new ApiError('already_running',409);
    const effectiveConfig=launchConfig(config,stage);
    const chosen=pickEngine({normal:engine,measuring,stage,hot:effectiveConfig.hot,exists:fs.existsSync});
    if(!fs.existsSync(chosen.path))throw new ApiError('engine_missing',409);if(!config.game||!fs.existsSync(config.game))throw new ApiError('game_missing',409);
    const id=new Date().toISOString().replace(/[:.]/g,'-')+'-'+crypto.randomBytes(3).toString('hex'),dir=path.join(launches,id);fs.mkdirSync(dir);
    const request=path.join(dir,'request.toml');fs.writeFileSync(request,makeRequest(effectiveConfig,stage,files));
    const record={id,launcher:require('./ui-build'),started:new Date().toISOString(),action:stage,status:'launching',stage:'starting',config:effectiveConfig,directory:dir,presence:config.presence?'waiting':'off',progress:null,exitCode:null,engine:{kind:chosen.kind,fallback:chosen.fallback},...(listInfo?{list:listInfo}:{})};save(record);
    if(stage==='run'&&effectiveConfig.close_radeon)closeRadeonFor(record);
    const out=fs.openSync(path.join(dir,'stdout.log'),'a'),err=fs.openSync(path.join(dir,'stderr.log'),'a');
    if(chosen.fallback)fs.writeSync(out,'Aurora: measuring engine not found; the normal engine runs and nothing is measured\n');
    const env={...process.env};for(const k of Object.keys(env))if(k.startsWith('ORLA_')||k.startsWith('ORLA_'))delete env[k];
    Object.assign(env,{ORLA_HOME:home,ORLA_LAUNCH_ID:id,ORLA_LOG:'info',ORLA_CACHE_DIR:path.join(home,'cache'),ORLA_DATA_DIR:path.join(home,'data')});
    const child=spawnImpl(chosen.path,['aurora','--request',request],{cwd:home,env,windowsHide:true,stdio:['ignore','pipe','pipe']});active={child,record};let finished=false;
    const finish=(code,signal,error)=>{if(finished)return;finished=true;record.ended=new Date().toISOString();record.exitCode=code;record.signal=signal||null;record.status=record.status==='cancelling'?'cancelled':error?'failed':code===0?'completed':'failed';record.error=error?.message||null;record.presence='off';save(record);fs.closeSync(out);fs.closeSync(err);last=record;active=null;};
    child.on('spawn',()=>{record.pid=child.pid;record.status='running';save(record);});
    for(const [stream,fd]of [[child.stdout,out],[child.stderr,err]]){stream.on('data',chunk=>{try{fs.writeSync(fd,chunk);}catch(e){record.logError=e.message;}});readline.createInterface({input:stream}).on('line',text=>line(text,record));}
    child.once('error',e=>finish(null,null,e));child.once('close',(code,signal)=>finish(code,signal));return record;
  }
  function start(stage){
    if(!['run','prepare','warm','resolve'].includes(stage))throw new ApiError('invalid_action');if(active)throw new ApiError('already_running',409);
    return launch(stage,{shipped:includedList(config,stage)});
  }
  // Export or import a pipeline list: the included one (import only) or a file the player chose.
  function pipelines(value){
    if(!value||typeof value!=='object'||Array.isArray(value)||Object.keys(value).some(k=>!['action','file','shipped'].includes(k)))throw new ApiError('invalid_action');
    const {action,file,shipped}=value;
    if(!LIST_ACTIONS.includes(action)||(shipped!==undefined&&typeof shipped!=='boolean'))throw new ApiError('invalid_action');
    if(active)throw new ApiError('already_running',409);
    if(shipped===true){
      if(action!=='import'||file!==undefined)throw new ApiError('invalid_action');
      if(!fs.existsSync(shippedList)||!listPathShape(shippedList))throw new ApiError('list_shipped_missing',409);
      return launch(action,{list:shippedList},{action,shipped:true,name:path.basename(shippedList)});
    }
    const checked=checkListPath(file,action);
    return launch(action,{list:checked},{action,shipped:false,name:path.basename(checked)});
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
  return {snapshot,saveConfig(value){config=validate(value);writeJson(configFile,storedForm(config));return config;},start,pipelines,stop,continueWarmup,logo,openLogs,readLog,home,shutdown(){if(active?.child.pid)try{stop();}catch{}}};
}
module.exports={checkListPath,includedList,listLine,commitLine,launchNotices,createBridge,pickEngine,validate,loadConfig,makeRequest,launchConfig,defaults,ApiError,canContinueWarmup,continuation,warmProgress,resumedProgress};
