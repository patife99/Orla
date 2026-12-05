const {test}=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
const {DRAW_DISTANCES,DENIED_NAMES,DENIED_PREFIXES,DENIED_WORDS,checkExtra}=require('./tweaks');
test('extra switches take spaces and empty parts and come out in one canonical form',()=>{
  assert.deepEqual(checkExtra(' ORLA_A=1 ; ;ORLA_B = 0.5 '),{ok:true,text:'ORLA_A=1;ORLA_B=0.5'});
  assert.deepEqual(checkExtra(''),{ok:true,text:''});
  assert.deepEqual(checkExtra(' ; ;'),{ok:true,text:''});
});
test('extra values keep numbers, lists and settings',()=>{
  for(const text of ['ORLA_TITLE_QUALITY=waterQuality=2,decalQuality=1','ORLA_VEHICLE_LOD_BIAS=-1.5','ORLA_LEAVE_OUT=51e19585b4753814','ORLA_WAVE32_RELAX=1','ORLA_COUNTED_LOOPS=1','ORLA_TEXTURE_AWAY_MS=3000;ORLA_THIN_THREADS=8','ORLA_COMMIT_BACKOFF=0','ORLA_VIEW_SLOT_WATCH=1;ORLA_VIEW_SLOT_HOLD=3','ORLA_TITLE_PRIORITY_MAX=-1'])assert.deepEqual(checkExtra(text),{ok:true,text});
});
test('extra switches refuse paths, programs and names Aurora manages',()=>{
  for(const t of ['ORLA_LOG_FILE=x','ORLA_PC_DXC=x','ORLA_LIGHT_PROBE=x','ORLA_CACHE_DIR=x','ORLA_KEY_MENU=F1','ORLA_TEST_A=1','ORLA_PANEL=0','ORLA_HOT=1','ORLA_OUTPUT=1920x1080','ORLA_WARM_WORKERS=4','ORLA_NEW_DIR=x','ORLA_CONSOLE_DXC=x','ORLA_MEMORY_MAX=1','ORLA_HOME=x','ORLA_PIPELINE_LIST_FILE=x'])assert.deepEqual(checkExtra(t),{ok:false,code:'extra_not_allowed'},t);
});
test('switches that take a file or a handle are refused and the plain ones pass',()=>{
  for(const name of ['ORLA_TIMELINE','ORLA_TIMELINE_AT','ORLA_TIMELINE_FRAMES','ORLA_BENCH','ORLA_RELAUNCHED_FROM'])assert.deepEqual(checkExtra(name+'=1'),{ok:false,code:'extra_not_allowed'},name);
  for(const text of ['ORLA_COMMIT_BACKOFF=0','ORLA_TITLE_PRIORITY_MAX=1','ORLA_VIEW_SLOT_WATCH=1','ORLA_VIEW_SLOT_HOLD=2','ORLA_COUNTED_LOOPS=1'])assert.deepEqual(checkExtra(text),{ok:true,text},text);
  assert.deepEqual(checkExtra('ORLA_PIPELINE_LIST_FILE=1'),{ok:false,code:'extra_not_allowed'});
});
test('the device removal switch is accepted with a plain value and refused with a path',()=>{
  assert.deepEqual(checkExtra('ORLA_D3D12_DRED=faults'),{ok:true,text:'ORLA_D3D12_DRED=faults'});
  for(const t of ['ORLA_D3D12_DRED=C:\\x','ORLA_D3D12_DRED=faults.log'])assert.deepEqual(checkExtra(t),{ok:false,code:'invalid_extra'},t);
});
test('extra switches refuse bad values and bad formats',()=>{
  const many=Array.from({length:33},(_,i)=>`ORLA_N${i}=1`);
  for(const t of ['ORLA_A=C:\\x','ORLA_A=a/b','ORLA_A=..\\x','ORLA_A=x.exe','ORLA_A=.5','ORLA_A=%TEMP%','ORLA_A="x"','ORLA_A=a b','ORLA_A=1.','orla_a=1','ORLA_=1','ORLA_A','ORLA_A=','ORLA_A=1;ORLA_A=2','ORLA_A=1\nORLA_B=2',many.join(';'),'a'.repeat(1001),'ORLA_A='+'1'.repeat(201),'ORLA_'+'A'.repeat(60)+'=1',null,1])assert.deepEqual(checkExtra(t),{ok:false,code:'invalid_extra'},String(t));
  assert.equal(checkExtra(many.slice(0,32).join(';')).ok,true);
});
test('the draw distance choices are the three Aurora offers',()=>assert.deepEqual(DRAW_DISTANCES,['console','reduced','minimal']));
test('the lists match the ones in tweaks.rs',()=>{
  const rust=fs.readFileSync(path.join(__dirname,'../../apps/orla/src/launcher/aurora/tweaks.rs'),'utf8');
  const listed=name=>{const start=rust.indexOf(`const ${name}: &[&str]`);assert.ok(start>=0,name);const body=rust.slice(start,rust.indexOf('];',start));return body.split('"').filter((_,i)=>i%2===1);};
  assert.deepEqual(DENIED_NAMES,listed('DENIED_NAMES'));
  assert.deepEqual(DENIED_PREFIXES,listed('DENIED_PREFIXES'));
  assert.deepEqual(DENIED_WORDS,listed('DENIED_WORDS'));
});
