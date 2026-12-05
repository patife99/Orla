'use strict';
const {ApiError}=require('./engine');
const AUTHORIZE='https://fluxer.com/api/v1/oauth2/authorize';
const CLIENT_ID='1578127940233732098';
const secret=/^[A-Za-z0-9_-]{43}$/,device=/^[A-Za-z0-9_-]{32}$/;
function authorizationUrl(value,service){
  let url;try{url=new URL(value);}catch{throw new ApiError('community_auth_url_invalid',502);}
  const expected={client_id:CLIENT_ID,redirect_uri:service+'/oauth/callback',response_type:'code',scope:'identify',prompt:'consent',code_challenge_method:'S256'};
  const names=[...Object.keys(expected),'state','code_challenge'];
  if(url.origin+url.pathname!==AUTHORIZE||url.username||url.password||url.hash||[...url.searchParams].length!==names.length||names.some(k=>url.searchParams.getAll(k).length!==1)||Object.entries(expected).some(([k,v])=>url.searchParams.get(k)!==v)||!secret.test(url.searchParams.get('state')||'')||!secret.test(url.searchParams.get('code_challenge')||''))throw new ApiError('community_auth_url_invalid',502);
  return url.href;
}
/** Device credentials and OAuth state are encrypted by the launcher vault.
 * read/write/complete operate on launcher storage; no credential reaches UI.
 * complete must durably save the linked credential BEFORE this module ACKs it.
 */
function createBrowserLink({request,vault,read,write,complete,isLinked,service,now=Date.now}){
  let revision=0,starting=null,polling=null;
  function status(){const s=read();let phase=s?.status||'idle',error=s?.error||null;if(phase==='starting'&&!starting&&!s?.sealed){phase='error';error='community_link_interrupted';}if(['starting','pending'].includes(phase)&&s?.expiresAt&&Date.parse(s.expiresAt)<=now())phase='expired';return{status:phase,expiresAt:['pending','starting'].includes(phase)?s?.expiresAt||null:null,error};}
  function flow(entry=read()){if(!entry?.sealed||!vault)return null;try{const value=JSON.parse(vault.open(entry.sealed));if(!device.test(value.deviceId)||!secret.test(value.deviceSecret))return null;authorizationUrl(value.authorizationUrl,service);return value;}catch{return null;}}
  const body=value=>({deviceId:value.deviceId,deviceSecret:value.deviceSecret});
  const redact=error=>/^community_[a-z_]+$/.test(error?.code||'')?error.code:'community_unavailable';
  function browserUrl(){const f=flow();if(status().status!=='pending'||!f)throw new ApiError('community_link_expired',409);return authorizationUrl(f.authorizationUrl,service);}
  function start(){
    if(starting)return starting;
    starting=(async()=>{
      if(!vault)throw new ApiError('community_secure_storage',409);
      if(isLinked())return null;
      if(status().status==='pending'&&flow())return browserUrl();
      const current=++revision;write({status:'starting',error:null});
      try{
        const value=await request('/oauth/device/start',{});
        if(!device.test(value.deviceId||'')||!secret.test(value.deviceSecret||'')||!Number.isFinite(Date.parse(value.expiresAt))||Date.parse(value.expiresAt)<=now()||Date.parse(value.expiresAt)>now()+15*60000||!Number.isInteger(value.pollIntervalMs)||value.pollIntervalMs<3000||value.pollIntervalMs>30000)throw new ApiError('community_unavailable',502);
        value.authorizationUrl=authorizationUrl(value.authorizationUrl,service);
        if(current!==revision){await request('/oauth/device/cancel',body(value)).catch(()=>{});return null;}
        write({status:'pending',expiresAt:value.expiresAt,sealed:vault.seal(JSON.stringify(value)),nextPollAt:now()+value.pollIntervalMs,error:null});return value.authorizationUrl;
      }catch(error){if(current===revision)write({status:'error',error:redact(error)});throw error;}
    })();starting.finally(()=>{starting=null;}).catch(()=>{});return starting;
  }
  async function acknowledge(value,current){
    try{await request('/oauth/device/ack',body(value));if(current===revision)write({status:'complete',error:null});}catch{} // Durable credential is already safe; retry ACK on the next tick.
  }
  function poll(){
    if(polling)return polling;
    polling=(async()=>{
      const entry=read();if(!['pending','complete'].includes(entry?.status)||!entry.sealed)return;
      const current=revision,value=flow(entry);
      if(!value){write({status:'error',error:'community_secure_storage'});return;}
      if(Date.parse(entry.expiresAt)<=now()){write({status:entry.status==='complete'?'complete':'expired',error:null});return;}
      if(entry.nextPollAt>now())return;
      write({...entry,nextPollAt:now()+value.pollIntervalMs});
      if(entry.status==='complete'){await acknowledge(value,current);return;}
      try{
        const answer=await request('/oauth/device/poll',body(value));if(current!==revision)return;
        if(answer.status==='pending'){if(read()?.error)write({...read(),error:null});return;}
        if(['expired','denied'].includes(answer.status)){const errors={oauth_denied:'community_link_denied',not_member:'community_not_member',oauth_exchange_failed:'community_unavailable'};write({status:answer.status,error:answer.status==='denied'?(errors[answer.reasonCode]||'community_link_denied'):null});return;}
        if(answer.status!=='complete'||!secret.test(answer.token||'')||answer.privacyVersion!==1||!Number.isFinite(Date.parse(answer.expiresAt))||Date.parse(answer.expiresAt)<=now())throw new ApiError('community_unavailable',502);
        complete(answer,{...read(),status:'complete',error:null});
        await acknowledge(value,current);
      }catch(error){if(current===revision&&read()?.status==='pending')write(error.code==='community_link_expired'?{status:'expired',error:null}:{...read(),error:redact(error)});}
    })();polling.finally(()=>{polling=null;}).catch(()=>{});return polling;
  }
  async function cancel(){const entry=read(),value=flow(entry);revision++;write({status:'cancelled',error:null});if(entry?.status==='pending'&&value)await request('/oauth/device/cancel',body(value)).catch(()=>{});return status();}
  return{status,start,poll,cancel,browserUrl};
}
module.exports={createBrowserLink,authorizationUrl,AUTHORIZE,CLIENT_ID};
