'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
const path=require('node:path');
const {closeRadeon,IMAGES}=require('./radeon');
const taskkill=path.win32.join('C:\\Windows','System32','taskkill.exe');
const fail=(code,extra={})=>Object.assign(Error('Command failed'),{code,...extra});
test('closes only the two Radeon Software images, by name, with the Windows taskkill, and reports what was running',async()=>{
  const calls=[];
  const run=(file,args,options,done)=>{calls.push([file,args,options.windowsHide]);args[2]==='AMDRSServ.exe'?done(null,'SUCCESS',''):done(fail(128),'','ERROR: not found');};
  assert.deepEqual(await closeRadeon({run,platform:'win32',systemRoot:'C:\\Windows'}),{found:['AMDRSServ.exe'],closed:['AMDRSServ.exe'],refused:[],unchecked:[]});
  assert.deepEqual(calls,IMAGES.map(image=>[taskkill,['/F','/IM',image],true]));
});
test('a process Windows will not let us end is reported with its reason and never retried elevated',async()=>{
  const calls=[];
  const run=(file,args,options,done)=>{calls.push(args);args[2]==='AMDRSServ.exe'
    ?done(fail(1),'','ERRO: o processo "AMDRSServ.exe" com PID 2016 não pôde ser finalizado.\r\nMotivo: Acesso negado.\r\n')
    :done(fail(128),'','');};
  const report=await closeRadeon({run,platform:'win32',systemRoot:'C:\\Windows'});
  assert.deepEqual(report,{found:['AMDRSServ.exe'],closed:[],refused:[{image:'AMDRSServ.exe',reason:'denied',code:1,message:'ERRO: o processo "AMDRSServ.exe" com PID 2016 n?o p?de ser finalizado.'}],unchecked:[]});
  assert.equal(calls.length,2);
  for(const [index,args] of calls.entries())assert.deepEqual(args,['/F','/IM',IMAGES[index]]);
});
test('a taskkill that times out or cannot start leaves the image unchecked',async()=>{
  const run=(file,args,options,done)=>{args[2]==='AMDRSServ.exe'
    ?done(fail(null,{killed:true,signal:'SIGTERM'}),'','')
    :done(fail('ENOENT',{message:'spawn taskkill ENOENT'}),'','');};
  assert.deepEqual(await closeRadeon({run,platform:'win32',systemRoot:'C:\\Windows'}),{found:[],closed:[],refused:[],unchecked:[
    {image:'AMDRSServ.exe',reason:'timeout',message:'Command failed'},
    {image:'AMDRSSrcExt.exe',reason:'unavailable',message:'spawn taskkill ENOENT'}]});
});
test('does nothing outside Windows and survives a runner that throws',async()=>{
  let called=false;
  assert.deepEqual(await closeRadeon({run:()=>{called=true;},platform:'linux'}),{found:[],closed:[],refused:[],unchecked:[]});
  assert.equal(called,false);
  const report=await closeRadeon({run:()=>{throw Error('ENOENT');},platform:'win32',systemRoot:'C:\\Windows'});
  assert.deepEqual(report.found,[]);
  assert.deepEqual(report.unchecked.map(u=>u.reason),['unavailable','unavailable']);
});
test('the default taskkill path keeps its backslash when SystemRoot is unset',()=>{
  const {taskkillPath}=require('./radeon');
  const saved=process.env.SystemRoot;delete process.env.SystemRoot;
  try{assert.equal(taskkillPath(),'C:\\Windows\\System32\\taskkill.exe');}finally{if(saved!==undefined)process.env.SystemRoot=saved;}
});
test('what is kept of a refused close is the exit code and the plain ASCII part of the message', async()=>{
  const bytes=Buffer.from('ERRO: o processo "AMDRSServ.exe" com PID 16404 n\u00e3o p\u00f4de ser finalizado.\r\n','latin1');
  const seen=[];
  const run=(file,args,options,done)=>{seen.push(options.encoding);args[2]==='AMDRSServ.exe'?done(fail(1),Buffer.alloc(0),bytes):done(fail(128),Buffer.alloc(0),Buffer.alloc(0));};
  const report=await closeRadeon({run,platform:'win32',systemRoot:'C:\Windows'});
  assert.deepEqual(seen,['buffer','buffer']);
  assert.equal(report.refused[0].code,1);assert.equal(report.refused[0].message,'ERRO: o processo "AMDRSServ.exe" com PID 16404 n?o p?de ser finalizado.');
  assert.ok(!/[^\x20-\x7e]/.test(report.refused[0].message));
});
