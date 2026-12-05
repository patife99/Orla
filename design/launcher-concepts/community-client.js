'use strict';
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto'),readline=require('node:readline');
const {ApiError}=require('./engine');
const {createBrowserLink}=require('./community-link');
const SERVICE='https://orla-community-bot-production.up.railway.app';
const INVITE='https://fluxer.com/invite/Re6fc1XP';
const hash=v=>crypto.createHash('sha256').update(v).digest('hex');
function contained(root,file){const relative=path.relative(fs.realpathSync(root),fs.realpathSync(file));return relative&&!relative.startsWith('..')&&!path.isAbsolute(relative);}
async function rows(file,consume){
  if(fs.statSync(file).size>100*1024*1024)throw new ApiError('community_report_too_large',413);
  const input=fs.createReadStream(file),lines=readline.createInterface({input,crlfDelay:Infinity});let header=null,count=0;
  try{for await(const line of lines){if(!header){header=line.split(',');continue;}if(++count>1000000)throw new ApiError('community_report_too_large',413);const parts=line.split(',');if(parts.length!==header.length)continue;consume(Object.fromEntries(header.map((key,i)=>[key,parts[i]===''?NaN:Number(parts[i])])));}}finally{lines.close();input.destroy();}
}
async function summarize(run,home,seed){
  if(!run||run.action!=='run'||!['completed','failed','cancelled','interrupted'].includes(run.status))throw new ApiError('community_run_unavailable',409);
  const runs=path.join(home,'runs'),session=(run.sessions||[]).find(s=>s.pid===run.childPid);
  if(!session||!fs.existsSync(runs)||!contained(runs,session.directory))throw new ApiError('community_run_unavailable',409);
  const frames=path.join(session.directory,'frames.csv'),samples=path.join(session.directory,'samples.csv'),manifest=path.join(session.directory,'session.toml');
  for(const file of [frames,samples,manifest])if(!fs.existsSync(file)||!contained(runs,file))throw new ApiError('community_run_unavailable',409);
  if(fs.statSync(manifest).size>1024*1024)throw new ApiError('community_report_too_large',413);
  const times=[];let duration=0,sum=0;
  await rows(frames,r=>{const value=r.real_frame_ms;if(Number.isFinite(value)&&value>0&&value<=600000&&Number.isFinite(r.elapsed_s)&&r.elapsed_s>=0){times.push(value);sum+=value;duration=Math.max(duration,r.elapsed_s);}});
  if(!times.length)throw new ApiError('community_no_samples',409);
  times.sort((a,b)=>a-b);const worst=times.slice(-Math.max(1,Math.ceil(times.length*.01))),metrics={fpsMean:1000/(sum/times.length),fpsP01:1000/(worst.reduce((a,b)=>a+b,0)/worst.length),frameMsMean:sum/times.length,frameMsP95:times[Math.max(0,Math.ceil(times.length*.95)-1)]};
  await rows(samples,r=>{for(const [field,column]of [['pipelinesPendingPeak','pipelines_making'],['shadersTranslated','shaders_translated'],['shadersCached','shaders_cached']])if(Number.isInteger(r[column])&&r[column]>=0&&r[column]<=100000000)metrics[field]=Math.max(metrics[field]||0,r[column]);});
  const versionText=fs.readFileSync(manifest,'utf8').slice(0,4096),native=/^version = "([A-Za-z0-9._+-]{1,100})"/m.exec(versionText)?.[1]||'unknown';
  const launcher=/^[A-Za-z0-9._+-]{1,100}$/.test(run.launcher?.version||'')?run.launcher.version:'unknown';
  return {schema:1,consentVersion:1,runId:hash(seed+'\0'+run.id),status:run.status,durationSeconds:Math.min(duration,604800),sampleCount:times.length,versions:{launcher,native},metrics};
}
function defaultVault(){if(!process.versions.electron)return null;try{const safe=require('electron').safeStorage;if(safe?.isEncryptionAvailable())return {seal:value=>safe.encryptString(value).toString('base64'),open:value=>safe.decryptString(Buffer.from(value,'base64'))};}catch{}return null;}
function createCommunity({home,fetchImpl=fetch,vault=defaultVault(),now=Date.now}={}){
  const file=path.join(home,'community.json');let state={schema:1,optIn:false,seed:crypto.randomBytes(32).toString('hex'),sent:[]},busy=false;
  try{const value=JSON.parse(fs.readFileSync(file,'utf8'));if(value.schema===1&&typeof value.seed==='string')state={...state,...value};}catch{}
  const save=()=>{fs.mkdirSync(home,{recursive:true});const temp=file+'.tmp-'+crypto.randomBytes(6).toString('hex'),fd=fs.openSync(temp,'wx',0o600);try{fs.writeFileSync(fd,JSON.stringify(state));fs.fsyncSync(fd);}finally{fs.closeSync(fd);}fs.renameSync(temp,file);};
  function token(){if(!vault||!state.credential||!Number.isFinite(Date.parse(state.expiresAt))||Date.parse(state.expiresAt)<=now())throw new ApiError('community_not_linked',401);try{return vault.open(state.credential);}catch{throw new ApiError('community_not_linked',401);}}
  function linked(){try{return !!token();}catch{return false;}}
  function status(){const active=linked();return {linked:active,optIn:active&&state.optIn===true,secureStorage:!!vault,expiresAt:active?state.expiresAt:null,lastReport:state.lastReport||null,service:SERVICE,invite:INVITE,link:browserLink.status()};}
  async function request(route,input,auth){let response;try{response=await fetchImpl(SERVICE+route,{method:'POST',redirect:'error',signal:AbortSignal.timeout(20000),headers:{'Content-Type':'application/json',...(auth?{Authorization:'Bearer '+auth}:{})},body:JSON.stringify(input)});}catch{throw new ApiError('community_unavailable',502);}
    let value;try{value=await response.json();}catch{throw new ApiError('community_unavailable',502);}
    if(!response.ok){const known={invalid_pair_code:'community_invalid_code',unauthorized:'community_not_linked',rate_limited:'community_rate_limited',oauth_not_configured:'community_oauth_unavailable',pairing_busy:'community_rate_limited',invalid_device_secret:'community_link_expired',invalid_device_request:'community_link_expired'};throw new ApiError(known[value.error]||'community_unavailable',response.status);}return value;
  }
  function saveCredential(value,linkState={status:'complete',error:null}){const previous=state;state={...state,credential:vault.seal(value.token),expiresAt:value.expiresAt,optIn:false,consentSince:null,browserLink:linkState};try{save();}catch(error){state=previous;throw error;}}
  const browserLink=createBrowserLink({request,vault,read:()=>state.browserLink,write:value=>{const previous=state.browserLink;state.browserLink=value;try{save();}catch(error){state.browserLink=previous;throw error;}},complete:saveCredential,isLinked:linked,service:SERVICE,now});
  async function pair(code){if(!vault)throw new ApiError('community_secure_storage',409);if(typeof code!=='string'||!/^[A-Fa-f0-9]{20}$/.test(code.trim()))throw new ApiError('community_invalid_code',400);
    if(['pending','starting'].includes(browserLink.status().status))await browserLink.cancel();
    const value=await request('/pair/redeem',{code:code.trim()});if(value.linked!==true||!/^[A-Za-z0-9_-]{43}$/.test(value.token||'')||!Number.isFinite(Date.parse(value.expiresAt)))throw new ApiError('community_unavailable',502);
    saveCredential(value);return status();}
  async function revoke(){let auth;try{auth=token();}catch{}await browserLink.cancel();if(auth)try{await request('/pair/revoke',{},auth);}catch(error){if(error.code!=='community_not_linked')throw error;}delete state.credential;delete state.expiresAt;state.optIn=false;state.consentSince=null;save();return status();}
  async function startLink(){const authorizationUrl=await browserLink.start();return{...status(),authorizationUrl};}
  async function cancelLink(){await browserLink.cancel();return status();}
  function linkBrowser(){return{...status(),authorizationUrl:browserLink.browserUrl()};}
  function consent(value){if(typeof value!=='boolean')throw new ApiError('invalid_config',400);if(value)token();state.optIn=value;state.consentSince=value?new Date(now()).toISOString():null;save();return status();}
  async function preview(run){return summarize(run,home,state.seed);}
  async function send(run){if(state.optIn!==true)throw new ApiError('community_consent_required',409);const auth=token();if(busy)throw new ApiError('community_busy',409);busy=true;
    try{const report=await preview(run);if(state.sent.includes(report.runId))return {accepted:true,duplicate:true};if(state.optIn!==true)throw new ApiError('community_consent_required',409);
      const result=await request('/telemetry',report,auth);state.sent.push(report.runId);state.sent=state.sent.slice(-1000);state.lastReport={at:new Date(now()).toISOString(),status:result.status||'sent'};save();return result;
    }finally{busy=false;}}
  async function auto(run){if(!state.optIn||!run||Date.parse(run.started)<Date.parse(state.consentSince)||!['completed','failed','cancelled','interrupted'].includes(run.status))return;
    const key=hash(state.seed+'\0'+run.id);if(state.sent.includes(key)||state.autoAttempt===key)return;state.autoAttempt=key;save();try{await send(run);}catch(error){state.lastReport={at:new Date(now()).toISOString(),status:error.code||'community_unavailable'};save();}}
  return {status,pair,revoke,consent,preview,send,auto,startLink,cancelLink,linkBrowser,pollLink:browserLink.poll};
}
module.exports={createCommunity,summarize,SERVICE,INVITE};
