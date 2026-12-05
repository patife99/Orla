'use strict';
// Closes the Radeon Software background processes that hold card memory beside the game (replay and
// overlay capture). They come back when the user opens Radeon Software or signs in again; nothing is
// uninstalled or disabled. Only by the user's setting (close_radeon), only on Windows, and never
// elevated: a process Windows will not let us end is reported, not retried.
const {execFile}=require('node:child_process'),path=require('node:path');
const IMAGES=['AMDRSServ.exe','AMDRSSrcExt.exe'];
// taskkill exit codes: 0 ended, 128 no such process, 1 refused.
const NOT_RUNNING=128,DENIED=1;
function taskkillPath(systemRoot=process.env.SystemRoot||'C:\\Windows'){return path.win32.join(systemRoot,'System32','taskkill.exe');}
// taskkill writes in the console code page, so only its ASCII part is kept; the exit code carries the rest.
function asciiText(text){return Buffer.isBuffer(text)?Array.from(text,b=>b<128?String.fromCharCode(b):'?').join(''):String(text??'').replace(/[^\x00-\x7f]/g,'?');}
function firstLine(text){return asciiText(text).split(/\r?\n/).map(s=>s.trim()).find(Boolean)?.slice(0,200)||'';}
function outcome(image,error,stderr){
  if(!error)return {image,result:'closed'};
  if(error.killed)return {image,result:'unchecked',reason:'timeout',message:firstLine(stderr)||firstLine(error.message)};
  if(error.code===NOT_RUNNING)return {image,result:'not_running'};
  if(typeof error.code==='number')return {image,result:'refused',reason:error.code===DENIED?'denied':'failed',code:error.code,message:firstLine(stderr)||firstLine(error.message)};
  return {image,result:'unchecked',reason:'unavailable',message:firstLine(error.message)};
}
function report(results){
  return {
    found:results.filter(r=>r.result==='closed'||r.result==='refused').map(r=>r.image),
    closed:results.filter(r=>r.result==='closed').map(r=>r.image),
    refused:results.filter(r=>r.result==='refused').map(({image,reason,code,message})=>({image,reason,code,message})),
    unchecked:results.filter(r=>r.result==='unchecked').map(({image,reason,message})=>({image,reason,message}))
  };
}
function closeRadeon({run=execFile,platform=process.platform,systemRoot}={}){
  if(platform!=='win32')return Promise.resolve(report([]));
  const file=taskkillPath(systemRoot);
  return Promise.all(IMAGES.map(image=>new Promise(resolve=>{
    try{run(file,['/F','/IM',image],{windowsHide:true,timeout:10000,encoding:'buffer'},(error,_stdout,stderr)=>resolve(outcome(image,error,stderr)));}
    catch(error){resolve(outcome(image,error,''));}
  }))).then(report);
}
module.exports={closeRadeon,IMAGES,taskkillPath};
