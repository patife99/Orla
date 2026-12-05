'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),os=require('node:os');
const {createCommunity,SERVICE}=require('./community-client');
const {authorizationUrl,AUTHORIZE,CLIENT_ID,createBrowserLink}=require('./community-link');
const access='T'.repeat(43),deviceId='D'.repeat(32),deviceSecret='S'.repeat(43);
const vault={seal:value=>'sealed:'+Buffer.from(value).toString('base64'),open:value=>Buffer.from(value.slice(7),'base64').toString()};
function auth(){const url=new URL(AUTHORIZE);for(const [key,value]of Object.entries({client_id:CLIENT_ID,redirect_uri:SERVICE+'/oauth/callback',response_type:'code',scope:'identify',prompt:'consent',state:'A'.repeat(43),code_challenge:'B'.repeat(43),code_challenge_method:'S256'}))url.searchParams.set(key,value);return url.href;}
const ok=value=>({ok:true,status:200,json:async()=>value});
function fixture(){
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'orla-browser-link-')),calls=[];let clock=1000000,answer={status:'pending'};
  const settings={home,vault,now:()=>clock,fetchImpl:async(url,options)=>{const route=url.slice(SERVICE.length),body=JSON.parse(options.body);calls.push({route,body});if(route==='/oauth/device/start')return ok({deviceId,deviceSecret,authorizationUrl:auth(),expiresAt:new Date(clock+600000).toISOString(),pollIntervalMs:3000});if(route==='/oauth/device/poll')return ok(typeof answer==='function'?await answer():answer);if(route==='/oauth/device/ack'){const saved=JSON.parse(fs.readFileSync(path.join(home,'community.json'),'utf8'));assert.equal(vault.open(saved.credential),access);return ok({acknowledged:true});}if(route==='/pair/redeem')return ok({linked:true,token:access,expiresAt:new Date(clock+9000000).toISOString()});return ok({cancelled:true});}};
  return{home,calls,settings,create:()=>createCommunity(settings),advance:n=>clock+=n,set answer(value){answer=value;},complete:()=>({status:'complete',token:access,expiresAt:new Date(clock+9000000).toISOString(),privacyVersion:1})};
}
test('OAuth target is pinned to the official client, callback, identify scope and S256',()=>{
  assert.equal(authorizationUrl(auth(),SERVICE),auth());
  for(const mutate of [u=>u.protocol='http:',u=>u.hostname='evil.test',u=>u.pathname='/oauth2/authorize',u=>u.searchParams.set('redirect_uri','https://evil.test/callback'),u=>u.searchParams.set('scope','identify email'),u=>u.searchParams.set('client_id','123'),u=>u.searchParams.set('code_challenge_method','plain'),u=>u.searchParams.append('state','duplicate'),u=>u.hash='token']){const url=new URL(auth());mutate(url);assert.throws(()=>authorizationUrl(url.href,SERVICE),/community_auth_url_invalid/);}
});
test('browser flow keeps secrets encrypted, polls at the interval and saves credentials before ACK',async()=>{
  const f=fixture(),client=f.create(),start=await client.startLink();assert.equal(start.authorizationUrl,auth());assert.equal(start.link.status,'pending');assert.equal(start.deviceSecret,undefined);const saved=fs.readFileSync(path.join(f.home,'community.json'),'utf8');for(const value of [deviceId,deviceSecret,auth()])assert.ok(!saved.includes(value));assert.ok(!JSON.stringify(client.status()).includes(deviceSecret));await client.pollLink();assert.equal(f.calls.length,1);
  f.advance(3000);f.answer=f.complete();await client.pollLink();assert.equal(client.status().linked,true);assert.equal(client.status().optIn,false);assert.equal(client.status().link.status,'complete');assert.deepEqual(f.calls.map(x=>x.route),['/oauth/device/start','/oauth/device/poll','/oauth/device/ack']);assert.equal(JSON.parse(fs.readFileSync(path.join(f.home,'community.json'),'utf8')).browserLink.sealed,undefined);
});
test('reopen and repeated start reuse one pending authorization',async()=>{
  const f=fixture(),client=f.create();await client.startLink();assert.equal((await client.startLink()).authorizationUrl,auth());assert.equal(client.linkBrowser().authorizationUrl,auth());assert.equal(f.calls.length,1);
});
test('pending browser authorization survives a launcher restart',async()=>{
  const f=fixture();await f.create().startLink();const restarted=f.create();assert.equal(restarted.status().link.status,'pending');f.advance(3000);f.answer=f.complete();await restarted.pollLink();assert.equal(restarted.status().linked,true);assert.equal(f.calls.filter(x=>x.route.endsWith('/start')).length,1);
});
test('cancel wins over a late successful poll and never installs its credential',async()=>{
  const f=fixture(),client=f.create();await client.startLink();f.advance(3000);let finish;f.answer=()=>new Promise(resolve=>{finish=resolve;});const polling=client.pollLink();await client.cancelLink();finish(f.complete());await polling;assert.equal(client.status().linked,false);assert.equal(client.status().link.status,'cancelled');assert.equal(f.calls.some(x=>x.route.endsWith('/ack')),false);
});
test('cancel wins over a late start response and cancels the new remote device',async()=>{
  const f=fixture(),base=f.settings.fetchImpl;let finish;f.settings.fetchImpl=async(url,opts)=>url.endsWith('/start')?new Promise(resolve=>{finish=()=>base(url,opts).then(resolve);}):base(url,opts);const client=f.create(),starting=client.startLink();await client.cancelLink();await finish();const result=await starting;assert.equal(result.authorizationUrl,null);assert.equal(result.link.status,'cancelled');assert.equal(f.calls.filter(x=>x.route.endsWith('/cancel')).length,1);
});
test('ACK failure retries only ACK after restart, preserving the saved link',async()=>{
  const f=fixture(),base=f.settings.fetchImpl;let fail=true;f.settings.fetchImpl=async(url,opts)=>{if(url.endsWith('/ack')&&fail){fail=false;throw Error('temporary network');}return base(url,opts);};const client=f.create();await client.startLink();f.advance(3000);f.answer=f.complete();await client.pollLink();assert.equal(client.status().linked,true);assert.ok(JSON.parse(fs.readFileSync(path.join(f.home,'community.json'),'utf8')).browserLink.sealed);const restarted=f.create();f.advance(3000);await restarted.pollLink();assert.equal(restarted.status().linked,true);assert.equal(f.calls.filter(x=>x.route.endsWith('/poll')).length,1);assert.equal(JSON.parse(fs.readFileSync(path.join(f.home,'community.json'),'utf8')).browserLink.sealed,undefined);
});
test('denied membership and expired service transactions offer a clean retry',async()=>{
  const f=fixture(),client=f.create();await client.startLink();f.advance(3000);f.answer={status:'denied',reasonCode:'not_member'};await client.pollLink();assert.equal(client.status().link.error,'community_not_member');assert.equal(client.status().linked,false);await client.startLink();f.advance(3000);f.answer={status:'expired'};await client.pollLink();assert.equal(client.status().link.status,'expired');assert.throws(()=>client.linkBrowser(),/community_link_expired/);assert.equal((await client.startLink()).link.status,'pending');
});
test('local expiration stops polling and interrupted starts remain retryable',async()=>{
  const f=fixture(),client=f.create();await client.startLink();f.advance(600001);await client.pollLink();assert.equal(client.status().link.status,'expired');assert.equal(f.calls.length,1);const file=path.join(f.home,'community.json'),saved=JSON.parse(fs.readFileSync(file,'utf8'));saved.browserLink={status:'starting'};fs.writeFileSync(file,JSON.stringify(saved));const restarted=f.create();assert.equal(restarted.status().link.status,'error');assert.equal(restarted.status().link.error,'community_link_interrupted');assert.equal((await restarted.startLink()).link.status,'pending');
});
test('legacy credentials and consent remain compatible until explicitly unlinked',async()=>{
  const f=fixture(),client=f.create();await client.pair('A'.repeat(20));client.consent(true);const restarted=f.create();assert.equal(restarted.status().linked,true);assert.equal(restarted.status().optIn,true);assert.equal((await restarted.startLink()).authorizationUrl,null);assert.equal(f.calls.length,1);await restarted.revoke();assert.equal(restarted.status().linked,false);assert.equal(restarted.status().optIn,false);
});
test('secure storage is mandatory and an invalid OAuth response never reaches the browser',async()=>{
  const f=fixture();f.settings.vault=null;await assert.rejects(f.create().startLink(),/community_secure_storage/);assert.equal(f.calls.length,0);f.settings.vault=vault;const base=f.settings.fetchImpl;f.settings.fetchImpl=async(url,opts)=>{const response=await base(url,opts),value=await response.json();return ok({...value,authorizationUrl:'https://evil.test'});};const client=f.create();await assert.rejects(client.startLink(),/community_auth_url_invalid/);assert.equal(client.status().link.status,'error');assert.equal(client.status().linked,false);
});
test('a credential storage failure never acknowledges the remote grant',async()=>{
  let state,clock=1000,acks=0;const link=createBrowserLink({service:SERVICE,vault,now:()=>clock,read:()=>state,write:value=>{state=value;},isLinked:()=>false,complete:()=>{throw Error('disk failure');},request:async route=>{if(route.endsWith('/start'))return{deviceId,deviceSecret,authorizationUrl:auth(),expiresAt:new Date(clock+600000).toISOString(),pollIntervalMs:3000};if(route.endsWith('/ack'))acks++;return{status:'complete',token:access,expiresAt:new Date(clock+900000).toISOString(),privacyVersion:1};}});await link.start();clock+=3000;await link.poll();assert.equal(acks,0);assert.equal(link.status().status,'pending');assert.equal(link.status().error,'community_unavailable');
});
