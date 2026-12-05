'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {createCommunity,summarize,SERVICE}=require('./community-client');
const {validateTelemetry}=require('../../apps/community-bot/telemetry');
function fixture(t){const home=fs.mkdtempSync(path.join(os.tmpdir(),'orla-community-client-'));t.after(()=>fs.rmSync(home,{recursive:true,force:true}));const directory=path.join(home,'runs','123-456');fs.mkdirSync(directory,{recursive:true});fs.writeFileSync(path.join(directory,'frames.csv'),'elapsed_s,real_frame_ms\n0.02,20\n0.04,20\n0.08,40\n');fs.writeFileSync(path.join(directory,'samples.csv'),'elapsed_s,pipelines_making,shaders_cached,shaders_translated\n0.04,12,56,3\n0.08,1,70,5\n');fs.writeFileSync(path.join(directory,'session.toml'),'version = "0.2.0"\ncommand = ["C:\\Users\\private"]\n[settings]\nTOKEN = "never-send"');return {home,run:{id:'local-timestamp-456',started:new Date(1000).toISOString(),action:'run',status:'completed',childPid:456,sessions:[{pid:456,directory}],launcher:{version:'0.2.5'},config:{game:'C:\\Users\\private'}}};}
const secret='T'.repeat(43),vault={seal:t=>'encrypted:'+Buffer.from(t).toString('hex'),open:v=>Buffer.from(v.slice(10),'hex').toString()};
test('summary derives actual frame aggregates, keeps native versions and never copies private run metadata',async t=>{const {home,run}=fixture(t),report=await summarize(run,home,'private-seed');assert.equal(report.sampleCount,3);assert.equal(report.metrics.fpsMean,37.5);assert.equal(report.metrics.fpsP01,25);assert.equal(report.metrics.frameMsP95,40);assert.equal(report.metrics.pipelinesPendingPeak,12);assert.equal(report.metrics.shadersCached,70);assert.equal(report.versions.native,'0.2.0');assert.deepEqual(validateTelemetry(report),report);const json=JSON.stringify(report);for(const value of ['Users','never-send','local-timestamp','private-seed'])assert.ok(!json.includes(value));});
test('summary refuses unfinished runs and session paths outside the owned runtime',async t=>{const {home,run}=fixture(t);await assert.rejects(summarize({...run,status:'running'},home,'seed'),/community_run_unavailable/);await assert.rejects(summarize({...run,sessions:[{pid:456,directory:os.tmpdir()}]},home,'seed'),/community_run_unavailable/);});
test('linking does not opt in, stores only encrypted credential and sends summaries only after consent',async t=>{const {home,run}=fixture(t),calls=[];const fetchImpl=async(url,options)=>{calls.push({url,options});return {ok:true,json:async()=>url.endsWith('/pair/redeem')?{linked:true,token:secret,expiresAt:new Date(9000000).toISOString()}:{accepted:true,status:'sent'}};};
  const client=createCommunity({home,vault,fetchImpl,now:()=>500});await client.pair('A'.repeat(20));assert.equal(client.status().linked,true);assert.equal(client.status().optIn,false);assert.equal(client.status().token,undefined);assert.ok(!fs.readFileSync(path.join(home,'community.json'),'utf8').includes(secret));await assert.rejects(client.send(run),/community_consent_required/);await client.auto(run);assert.equal(calls.length,1);
  client.consent(true);await client.auto(run);assert.equal(calls.length,2);assert.equal(calls[1].url,SERVICE+'/telemetry');assert.equal(calls[1].options.redirect,'error');assert.equal(calls[1].options.headers.Authorization,'Bearer '+secret);validateTelemetry(JSON.parse(calls[1].options.body));await client.auto(run);assert.equal(calls.length,2);await client.revoke();assert.equal(client.status().linked,false);assert.equal(client.status().optIn,false);
});
test('secure storage and redirect-safe errors fail closed',async t=>{const {home}=fixture(t);const client=createCommunity({home,vault:null});await assert.rejects(client.pair('A'.repeat(20)),/community_secure_storage/);const failing=createCommunity({home,vault,fetchImpl:async()=>{throw Error('network with sensitive data');}});await assert.rejects(failing.pair('A'.repeat(20)),error=>error.message==='community_unavailable');});

test('the full report names the machine and the settings, and nothing that identifies the person',()=>{
  const {machine,asked}=require('./community-client');
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'orla-machine-')),runs=path.join(dir,'runs'),session=path.join(runs,'1-2');
  fs.mkdirSync(session,{recursive:true});
  fs.writeFileSync(path.join(session,'runtime.log'),'22:20:29.256 INFO  [gpu] host D3D12 adapter adapter="AMD Radeon RX 9070" vendor=0x1002 device=0x7550 vram_mb=16191\n');
  const system={cpus:()=>Array(16).fill({model:'AMD Ryzen 7 5800X3D 8-Core Processor   '}),totalmem:()=>64*2**30,release:()=>'10.0.26300',platform:()=>'win32'};
  assert.deepEqual(machine({directory:session},runs,system),{gpuModel:'AMD Radeon RX 9070',vramGb:16,cpuModel:'AMD Ryzen 7 5800X3D 8-Core Processor',cpuThreads:16,ramGb:64,os:'Windows 11 build 26300'});
  // A name with anything but letters, digits and a few signs is left out rather than sent.
  const odd={...system,cpus:()=>[{model:'C:/Users/someone'}]};
  assert.equal(machine({directory:session},runs,odd).cpuModel,undefined);
  assert.equal(machine({directory:session},runs,{...system,cpus:()=>[{model:'Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz'}]}).cpuModel,'Intel(R) Core(TM) i7-9700K CPU');
  assert.deepEqual(asked({output:'3840x2160',upscaler:'FSR 4',quality:'Quality',profile:'Portwatch',framegen:false,raytracing:false,memory_max:true,game:'P:/games/x.exe',details:'Em Leonida'}),
    {output:'3840x2160',upscaler:'FSR 4',quality:'Quality',profile:'Portwatch',frameGeneration:false,rayTracing:false,memoryMax:true});
  assert.deepEqual(asked({output:'../x',upscaler:'a\nb'}),{});
  fs.rmSync(dir,{recursive:true,force:true});
});
