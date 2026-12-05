'use strict';
(function(){
// The counterpart of apps/orla/src/launcher/aurora/tweaks.rs: the same rules for the
// draw distance choice and the player's own switches.
const DRAW_DISTANCES=['console','reduced','minimal'];
const MAX_TEXT=1000,MAX_PAIRS=32,MAX_NAME=64,MAX_VALUE=200;
const DENIED_NAMES=[
  'ORLA_HOME','ORLA_LAUNCH_ID','ORLA_LANGUAGE','ORLA_ENGINE','ORLA_GAME_ROOT','ORLA_GAME_DIR','ORLA_PARENT_SESSION',
  'ORLA_CONFIG','ORLA_CACHE_DIR','ORLA_DATA_DIR','ORLA_D3D12_ADAPTER',
  'ORLA_FIDELITYFX_DIR','ORLA_STREAMLINE_DIR','ORLA_DLSS','ORLA_DLSS_FRAMEGEN',
  'ORLA_LOG','ORLA_LOG_FILE','ORLA_SAVE_PROFILE',
  'ORLA_OVERLAY','ORLA_PANEL','ORLA_STARTUP_CARD','ORLA_OUTPUT',
  'ORLA_TEXTURE_NO_WAIT','ORLA_MOTION_BLUR','ORLA_TEXTURE_STORE','ORLA_MEMORY_MAX','ORLA_PRESENT_SMOOTH',
  'ORLA_THIN_SPLIT','ORLA_STATS_LOG','ORLA_HOT',
  'ORLA_WARMUP','ORLA_WARM_WORKERS','ORLA_WARMUP_TARGET','ORLA_WARM_STOP_FILE','ORLA_WARM_SOURCE_CATALOGUE','ORLA_WARM_DISCOVER','ORLA_WARM_TRUST_OLD',
  'ORLA_COMMUNITY_LOGO',
  'ORLA_AUDIO_CAPTURE','ORLA_BCPACK_CASES','ORLA_BCPACK_TABLES','ORLA_CAPTURE','ORLA_DISPLAY_PROFILE_TEST_IMAGE','ORLA_DSTORAGE_LOG',
  'ORLA_DXIL','ORLA_EMIT_DUMP','ORLA_LAUNCHER_SHOTS','ORLA_LIGHT_PROBE','ORLA_MEMORY_DUMP','ORLA_OVERLAY_SHOTS','ORLA_PC_DXC',
  'ORLA_PIPELINE_BOOK','ORLA_POP_FOLDER','ORLA_RECORD','ORLA_REC_FOLDER','ORLA_SAVE_CHILD',
  'ORLA_SHADER_CENSUS','ORLA_SHADER_SAVE','ORLA_WRITE_SITES','ORLA_XMA_REFERENCE','ORLA_XMA_STREAMS',
  'ORLA_CONSOLE_DXC','ORLA_FAULT_BOOK','ORLA_FAULT_BOOK_AT','ORLA_TRAP_LOG','ORLA_SAVE_OP',
  'ORLA_TIMELINE','ORLA_TIMELINE_AT','ORLA_TIMELINE_FRAMES','ORLA_BENCH','ORLA_RELAUNCHED_FROM',
];
const DENIED_PREFIXES=['ORLA_KEY_','ORLA_TEST_','ORLA_BACKGROUND_','ORLA_CONTINUE','ORLA_WARM'];
const DENIED_WORDS=[
  'DIR','DIRS','FILE','FILES','PATH','PATHS','ROOT','HOME','EXE','DLL','DXC','DXIL',
  'DUMP','CAPTURE','SHOT','SHOTS','FOLDER','RECORD','REC','CENSUS','SAVE','LOG','STORE',
  'CONFIG','ENGINE','SESSION','CATALOGUE','PROFILE','PROBE','BOOK','SITES','REFERENCE','STREAMS','TABLES','CASES','IMAGE','CHILD',
];
const VALUE=/^(?:[A-Za-z0-9_,+=-]|(?<=\d)\.(?=\d))+$/;
const bad={ok:false,code:'invalid_extra'},refused={ok:false,code:'extra_not_allowed'};
function denied(name){return DENIED_NAMES.includes(name)||DENIED_PREFIXES.some(p=>name.startsWith(p))||name.slice(5).split('_').some(w=>DENIED_WORDS.includes(w));}
function checkExtra(text){
  if(typeof text!=='string'||[...text].length>MAX_TEXT||/[\u0000-\u001f\u007f-\u009f]/.test(text))return bad;
  const pairs=[];
  for(const part of text.split(';').map(p=>p.trim()).filter(Boolean)){
    const at=part.indexOf('=');if(at<0)return bad;
    const name=part.slice(0,at).trim(),value=part.slice(at+1).trim();
    if(name.length>MAX_NAME||!/^ORLA_[A-Z0-9_]+$/.test(name))return bad;
    if(denied(name))return refused;
    if(!value||value.length>MAX_VALUE||!VALUE.test(value))return bad;
    if(pairs.some(([n])=>n===name)||pairs.length>=MAX_PAIRS)return bad;
    pairs.push([name,value]);
  }
  return {ok:true,text:pairs.map(([n,v])=>`${n}=${v}`).join(';')};
}
const tweaks={DRAW_DISTANCES,DENIED_NAMES,DENIED_PREFIXES,DENIED_WORDS,checkExtra};
if(typeof module!=='undefined'&&module.exports)module.exports=tweaks;else globalThis.OrlaTweaks=tweaks;
})();
