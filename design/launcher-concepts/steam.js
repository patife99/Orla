'use strict';
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const {execFile,spawn}=require('node:child_process');
const {promisify}=require('node:util');const exec=promisify(execFile);
const system=name=>path.join(process.env.SystemRoot||'C:\\Windows','System32',name);
// Binary KeyValues. Unknown field types fail closed. Untouched nodes retain
// their exact bytes, including existing shortcuts, tags and future fields.
function decode(buffer){
  if(buffer.length>8*1024*1024)throw Error('steam_invalid_file');let offset=0,count=0;
  function string(){const end=buffer.indexOf(0,offset);if(end<0)throw Error('steam_invalid_file');const value=buffer.toString('utf8',offset,end);offset=end+1;return value;}
  function nodes(depth=0){if(depth>24)throw Error('steam_invalid_file');const list=[];
    while(offset<buffer.length){const start=offset,type=buffer[offset++];if(type===8)return list;if(++count>50000)throw Error('steam_invalid_file');
      const key=string();let value;
      if(type===0)value=nodes(depth+1);
      else if(type===1)value=string();
      else{const size=({2:4,3:4,4:4,6:4,7:8})[type];if(!size||offset+size>buffer.length)throw Error('steam_invalid_file');value=buffer.subarray(offset,offset+size);offset+=size;}
      list.push({type,key,value,raw:buffer.subarray(start,offset)});
    }throw Error('steam_invalid_file');
  }
  const result=nodes();if(offset!==buffer.length)throw Error('steam_invalid_file');return result;
}
function encode(nodes){return Buffer.concat([...nodes.map(n=>n.raw||Buffer.concat([Buffer.from([n.type]),Buffer.from(n.key+'\0'),n.type===0?encode(n.value):n.type===1?Buffer.from(n.value+'\0'):n.value])),Buffer.from([8])]);}
function crc32(value){let crc=0xffffffff;for(const byte of Buffer.from(value)){crc^=byte;for(let bit=0;bit<8;bit++)crc=(crc>>>1)^((crc&1)?0xedb88320:0);}return (crc^0xffffffff)>>>0;}
const string=(key,value)=>({type:1,key,value});
const integer=(key,value)=>{const data=Buffer.alloc(4);data.writeUInt32LE(value>>>0);return {type:2,key,value:data};};
const get=(nodes,key)=>nodes.find(n=>n.key.toLowerCase()===key.toLowerCase());
const gameId=appid=>((BigInt(appid>>>0)<<32n)|0x02000000n).toString();
function addShortcut(buffer,exe){
  if(!path.win32.isAbsolute(exe)||/["\0\r\n]/.test(exe))throw Error('steam_invalid_exe');
  const tree=buffer?decode(buffer):[{type:0,key:'shortcuts',value:[]}],root=get(tree,'shortcuts');if(!root||root.type!==0)throw Error('steam_invalid_file');
  const quoted='"'+exe+'"',existing=root.value.find(n=>n.type===0&&get(n.value,'appname')?.value==='Orla'&&get(n.value,'exe')?.value.toLowerCase()===quoted.toLowerCase());
  if(existing){const id=get(existing.value,'appid');if(id?.type!==2)throw Error('steam_invalid_file');return {buffer:buffer||encode(tree),appid:id.value.readUInt32LE(),changed:false};}
  const appid=(crc32(quoted+'Orla')|0x80000000)>>>0;
  if(root.value.some(n=>n.type===0&&get(n.value,'appid')?.value?.readUInt32LE?.()===appid))throw Error('steam_id_conflict');
  const index=Math.max(-1,...root.value.map(n=>/^\d+$/.test(n.key)?Number(n.key):-1))+1;
  root.value.push({type:0,key:String(index),value:[integer('appid',appid),string('AppName','Orla'),string('Exe',quoted),string('StartDir','"'+path.win32.dirname(exe)+'"'),string('icon',exe),string('ShortcutPath',''),string('LaunchOptions','--via-steam'),integer('IsHidden',0),integer('AllowDesktopConfig',1),integer('AllowOverlay',1),integer('OpenVR',0),integer('Devkit',0),string('DevkitGameID',''),integer('DevkitOverrideAppID',0),integer('LastPlayTime',0),string('FlatpakAppID',''),{type:0,key:'tags',value:[string('0','Orla')]}]});
  delete root.raw;return {buffer:encode(tree),appid,changed:true};
}
async function discover(){
  try {
    const {stdout}=await exec(system('reg.exe'),['query','HKCU\\Software\\Valve\\Steam','/v','SteamPath'],{windowsHide:true});
    const dir=stdout.match(/SteamPath\s+REG_SZ\s+(.+)/)?.[1].trim();if(!dir||!path.isAbsolute(dir)||!fs.existsSync(path.join(dir,'steam.exe')))return null;
    let account;
    try {const r=await exec(system('reg.exe'),['query','HKCU\\Software\\Valve\\Steam\\ActiveProcess','/v','ActiveUser'],{windowsHide:true});const active=Number(r.stdout.match(/ActiveUser\s+REG_DWORD\s+(0x[0-9a-f]+)/i)?.[1]);if(active>0)account=String(active);}catch{}
    if(!account){try {const text=fs.readFileSync(path.join(dir,'config','loginusers.vdf'),'utf8');const recent=[...text.matchAll(/"(\d{17})"\s*\{([^{}]*)\}/g)].find(m=>/"MostRecent"\s*"1"/.test(m[2]));if(recent)account=String(BigInt(recent[1])-76561197960265728n);}catch{}}
    if(!account){const accounts=fs.readdirSync(path.join(dir,'userdata')).filter(n=>/^\d+$/.test(n)&&n!=='0');if(accounts.length===1)account=accounts[0];}
    return {exe:path.join(dir,'steam.exe'),file:account?path.join(dir,'userdata',account,'config','shortcuts.vdf'):null};
  }catch{return null;}
}
async function isRunning(){const {stdout}=await exec(system('tasklist.exe'),['/FI','IMAGENAME eq steam.exe','/FO','CSV','/NH'],{windowsHide:true});return /^"steam\.exe"/im.test(stdout);}
function createSteam({launcher,confirmClose,isBusy,quitForSteam}){
  let busy=false;
  async function status(){const install=await discover();if(!install)return {installed:false,registered:false};let appid=null,error=null;
    if(install.file&&fs.existsSync(install.file)){try{const result=addShortcut(fs.readFileSync(install.file),launcher);if(!result.changed)appid=result.appid;}catch(e){error=e.message;}}
    return {installed:true,registered:appid!==null,accountReady:!!install.file,appid,gameId:appid===null?null:gameId(appid),viaSteam:process.argv.includes('--via-steam')||!!process.env.SteamAppId,error};
  }
  async function register(){
    if(busy)throw Error('steam_busy');if(await isBusy())throw Error('steam_session_active');busy=true;let stopped=false,install;
    try{
      install=await discover();if(!install)throw Error('steam_missing');if(!install.file)throw Error('steam_account_missing');
      const before=fs.existsSync(install.file)?fs.readFileSync(install.file):null;
      // Validate before asking the client to close. Re-read after its clean exit.
      if(!addShortcut(before,launcher).changed)return status();
      if(await isRunning()){
        if(!await confirmClose())return {cancelled:true};
        const child=spawn(install.exe,['-shutdown'],{windowsHide:true,stdio:'ignore'});child.on('error',()=>{});stopped=true;
        const deadline=Date.now()+20000;while(await isRunning()){if(Date.now()>deadline)throw Error('steam_close_timeout');await new Promise(r=>setTimeout(r,400));}
      }
      const original=fs.existsSync(install.file)?fs.readFileSync(install.file):null,result=addShortcut(original,launcher);
      if(result.changed){
        if(await isRunning())throw Error('steam_reopened');
        fs.mkdirSync(path.dirname(install.file),{recursive:true});
        if(original)fs.copyFileSync(install.file,install.file+'.orla-backup-'+Date.now(),fs.constants.COPYFILE_EXCL);
        const temp=install.file+'.orla-'+crypto.randomBytes(4).toString('hex')+'.tmp';fs.writeFileSync(temp,result.buffer,{flag:'wx'});
        // Validate what will be installed before replacing the original.
        decode(fs.readFileSync(temp));fs.renameSync(temp,install.file);
      }
      return {...await status(),registered:true,appid:result.appid,gameId:gameId(result.appid)};
    }finally{busy=false;if(stopped&&install){const child=spawn(install.exe,[],{detached:true,windowsHide:true,stdio:'ignore'});child.on('error',()=>{});child.unref();}}
  }
  async function launch(){if(await isBusy())throw Error('steam_session_active');const current=await status(),install=await discover();if(!current.registered||!install)throw Error('steam_not_registered');await quitForSteam(install.exe,'steam://rungameid/'+current.gameId);return {launched:true};}
  async function bigPicture(){const install=await discover();if(!install)throw Error('steam_missing');const child=spawn(install.exe,['steam://open/bigpicture'],{detached:true,windowsHide:true,stdio:'ignore'});child.on('error',()=>{});child.unref();return {opened:true};}
  return {status,register,launch,bigPicture};
}
module.exports={decode,encode,addShortcut,crc32,gameId,createSteam};
