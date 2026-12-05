'use strict';
const {app,BrowserWindow,ipcMain,dialog,shell,session}=require('electron');
const path=require('node:path'),fs=require('node:fs');
const origin='http://127.0.0.1:4173';
let window,ownedServer,closing=false;
app.setName('Orla');
if(!app.requestSingleInstanceLock())app.quit();
else {
  app.on('second-instance',()=>{if(window){if(window.isMinimized())window.restore();window.show();window.focus();}});
  app.whenReady().then(start).catch(error=>{dialog.showErrorBox('Orla',error.message);app.quit();});
}
async function start(){
  app.setAppUserModelId('studio.orla.aurora');
  const locationFile=path.join(app.getPath('userData'),'runtime-location.json');
  let priorHome;
  try { priorHome=JSON.parse(fs.readFileSync(locationFile,'utf8')).home; } catch {}
  let data,shared=false;
  try { const response=await fetch(origin+'/api/bootstrap',{signal:AbortSignal.timeout(1500)});data=await response.json(); } catch {}
  if(data){
    if(data.product!=='Orla Aurora')throw Error('Porta 4173 em uso por outro aplicativo / Port 4173 is used by another application.');
    priorHome=data.home;
    fs.mkdirSync(path.dirname(locationFile),{recursive:true});
    fs.writeFileSync(locationFile,JSON.stringify({home:data.home}));
    shared=data.uiBuild===require('./ui-build').uiBuild;
    if(!shared){
      if(data.active)throw Error('Finalize a sessão antes de atualizar o Orla. / Finish the session before updating Orla.');
      const response=await fetch(origin+'/api/restart-desktop',{method:'POST',headers:{'X-Orla-Token':data.token,'Content-Type':'application/json'},body:'{}'});
      if(!response.ok)throw Error('Feche o Orla anterior e abra esta versão novamente. / Close the previous Orla and reopen this version.');
      let released=false;
      for(let attempt=0;attempt<20;attempt++){
        try {await fetch(origin+'/api/bootstrap',{signal:AbortSignal.timeout(300)});}
        catch {released=true;break;}
        await new Promise(resolve=>setTimeout(resolve,100));
      }
      if(!released)throw Error('O servidor antigo ainda está encerrando. Abra o Orla novamente. / The old server is still stopping. Reopen Orla.');
    }
  }
  if(!shared){
    if(app.isPackaged){
      process.env.ORLA_ENGINE=path.join(process.resourcesPath,'native','Orla.exe');
      process.env.ORLA_ENGINE_DIAG=path.join(process.resourcesPath,'native','diag','Orla.exe');
      process.env.ORLA_PIPELINE_LIST_FILE=path.join(process.resourcesPath,'pipelines','orla-pipelines.orlalist');
      process.env.ORLA_HOME??=typeof priorHome==='string'&&path.isAbsolute(priorHome)?priorHome:path.join(path.dirname(app.getPath('exe')),'Orla-data');
      process.env.ORLA_GAME_ROOT??=path.join(path.parse(app.getPath('exe')).root,'games');
    }
    ownedServer=require('./server');await ownedServer.ready;
  }
  session.defaultSession.setPermissionRequestHandler((_wc,_permission,callback)=>callback(false));
  session.defaultSession.setPermissionCheckHandler(()=>false);
  window=new BrowserWindow({width:1360,height:900,minWidth:900,minHeight:650,title:`Orla ${app.getVersion()} — Aurora`,backgroundColor:'#21162b',show:false,
    icon:path.join(__dirname,'assets','orla-mark.png'),titleBarStyle:'hidden',titleBarOverlay:{color:'#21162b',symbolColor:'#f8e5ef',height:36},
    webPreferences:{preload:path.join(__dirname,'preload.js'),sandbox:true,contextIsolation:true,nodeIntegration:false,webSecurity:true}});
  window.webContents.setWindowOpenHandler(({url})=>{
    if(['https://www.rockstargames.com/VI/media/artwork-wallpapers','https://fluxer.com/invite/Re6fc1XP'].includes(url))shell.openExternal(url);
    return {action:'deny'};
  });
  window.webContents.on('will-navigate',(event,url)=>{if(new URL(url).origin!==origin)event.preventDefault();});
  window.webContents.on('page-title-updated',event=>event.preventDefault());
  window.once('ready-to-show',()=>window.show());
  async function backend(){const response=await fetch(origin+'/api/bootstrap');return response.json();}
  ipcMain.handle('orla:community-link',async(event,action)=>{
    if(event.sender!==window.webContents||event.senderFrame!==window.webContents.mainFrame||new URL(event.senderFrame.url).origin!==origin)throw Error('Untrusted caller');
    if(!['start','reopen'].includes(action))return {error:'invalid_action'};
    try{
      const bootstrap=await backend(),response=await fetch(origin+'/api/community/link/'+(action==='start'?'start':'browser'),{method:'POST',headers:{'X-Orla-Token':bootstrap.token,'Content-Type':'application/json'},body:'{}'}),result=await response.json();
      if(!response.ok)return {error:result.error||'community_unavailable'};
      if(result.authorizationUrl){const url=require('./community-link').authorizationUrl(result.authorizationUrl,require('./community-client').SERVICE);try{await shell.openExternal(url);}catch{return {error:'community_browser_open'};}}
      const {authorizationUrl,...visible}=result;return visible;
    }catch(error){return {error:/^community_[a-z_]+$/.test(error.code||'')?error.code:'community_unavailable'};}
  });
  const updateConfig=require('./update-config.json');
  const updateCore=require('./updater').createUpdater({currentVersion:app.getVersion(),installDir:path.dirname(app.getPath('exe')),
    userDataDir:ownedServer?.bridge.home||priorHome,...(app.isPackaged?updateConfig:{}),
    isBusy:async()=>!!(ownedServer?ownedServer.bridge.snapshot().active:(await backend()).active)});
  const updates=require('./update-lifecycle').createUpdateLifecycle({updater:updateCore,
    isBusy:async()=>!!(ownedServer?ownedServer.bridge.snapshot().active:(await backend()).active),
    canInstall:()=>app.isPackaged&&!!ownedServer,
    pauseLaunches:()=>ownedServer.setUpdatePending(true),resumeLaunches:()=>ownedServer.setUpdatePending(false),
    quit:()=>{closing=true;app.quit();}});
  ipcMain.handle('orla:update',async(event,action)=>{
    if(event.sender!==window.webContents||event.senderFrame!==window.webContents.mainFrame||new URL(event.senderFrame.url).origin!==origin)throw Error('Untrusted caller');
    if(!['status','check','install'].includes(action))return {error:'invalid_action'};
    try{if(action!=='status')await updates[action]();return await updates.status();}catch(error){return {error:error.code||error.message||'update_failed'};}
  });
  const steam=require('./steam').createSteam({launcher:app.getPath('exe'),isBusy:async()=>!!(await backend()).active,
    confirmClose:async()=>{const en=(await backend()).config.language==='en';const result=await dialog.showMessageBox(window,{type:'question',title:'Orla · Steam',message:en?'Restart Steam to add Orla?':'Reiniciar a Steam para adicionar o Orla?',detail:en?'Close your running Steam games first. Orla backs up your shortcuts, adds its own entry and reopens Steam.':'Feche seus jogos da Steam antes de continuar. O Orla cria um backup dos atalhos, adiciona sua entrada e reabre a Steam.',buttons:en?['Cancel','Add and restart Steam']:['Cancelar','Adicionar e reiniciar Steam'],defaultId:0,cancelId:0});return result.response===1;},
    quitForSteam:async(exe,uri)=>{
      if(!ownedServer){const data=await backend();const response=await fetch(origin+'/api/restart-desktop',{method:'POST',headers:{'X-Orla-Token':data.token,'Content-Type':'application/json'},body:'{}'});if(!response.ok)throw Error('steam_session_active');}
      else ownedServer.server.close();
      app.releaseSingleInstanceLock();closing=true;
      const child=require('node:child_process').spawn(exe,[uri],{detached:true,windowsHide:true,stdio:'ignore'});child.on('error',()=>{});child.unref();app.quit();
    }});
  ipcMain.handle('orla:steam',async(event,action)=>{
    if(event.sender!==window.webContents||event.senderFrame!==window.webContents.mainFrame||new URL(event.senderFrame.url).origin!==origin)throw Error('Untrusted caller');
    if(!['status','register','launch','bigPicture'].includes(action))return {error:'invalid_action'};
    try{return await steam[action]();}catch(e){return {error:e.message};}
  });
  ipcMain.handle('orla:choose-game',async event=>{
    if(event.sender!==window.webContents||event.senderFrame!==window.webContents.mainFrame||new URL(event.senderFrame.url).origin!==origin)throw Error('Untrusted caller');
    const result=await dialog.showOpenDialog(window,{title:'Grand Theft Auto VI',properties:['openFile'],filters:[{name:'game_scarlett_master.exe',extensions:['exe']}]});
    if(result.canceled)return null;
    const file=result.filePaths[0];
    if(path.basename(file).toLowerCase()!=='game_scarlett_master.exe'||!fs.statSync(file).isFile())throw Error('invalid_game');
    return file;
  });
  ipcMain.handle('orla:pipeline-list',async(event,mode)=>{
    if(event.sender!==window.webContents||event.senderFrame!==window.webContents.mainFrame||new URL(event.senderFrame.url).origin!==origin)throw Error('Untrusted caller');
    if(!['import','export'].includes(mode))return {error:'invalid_action'};
    const en=(await backend()).config.language==='en',filters=[{name:en?'Orla pipeline list':'Lista de pipelines do Orla',extensions:['orlalist']}];
    const result=mode==='import'
      ?await dialog.showOpenDialog(window,{title:en?'Import pipeline list':'Importar lista de pipelines',properties:['openFile'],filters})
      :await dialog.showSaveDialog(window,{title:en?'Export pipeline list':'Exportar lista de pipelines',defaultPath:path.join(app.getPath('documents'),'orla-pipelines.orlalist'),filters});
    if(result.canceled)return null;
    const file=mode==='import'?result.filePaths[0]:result.filePath;
    if(typeof file!=='string'||path.extname(file).toLowerCase()!=='.orlalist')return {error:'list_path'};
    return file;
  });
  let updateClosePending=false;
  window.on('close',async event=>{
    if(closing||!ownedServer)return;
    if(updateClosePending){event.preventDefault();return;}
    if(ownedServer.bridge.snapshot().active){
      event.preventDefault();const en=ownedServer.bridge.snapshot().config.language==='en';
      const choice=await dialog.showMessageBox(window,{type:'question',title:'Orla',message:en?'A session is still running.':'Uma sessão ainda está em execução.',detail:en?'Closing Orla stops the session. Unsaved progress may be lost.':'Fechar o Orla encerra a sessão. Progresso não salvo pode ser perdido.',buttons:en?['Keep playing','Stop and close']:['Continuar jogando','Encerrar e fechar'],defaultId:0,cancelId:0});
      if(choice.response===1){closing=true;ownedServer.bridge.shutdown();window.close();}
    }else if(updateCore.status().state==='staged'){
      event.preventDefault();updateClosePending=true;
      try{await updates.install();}
      catch{const en=ownedServer.bridge.snapshot().config.language==='en';await dialog.showMessageBox(window,{type:'warning',title:'Orla',message:en?'The update could not be scheduled.':'Não foi possível agendar a atualização.',detail:en?'Your current installation is preserved. You can retry in Your space → Connections.':'Sua instalação atual foi preservada. Tente novamente em Seu espaço → Conexões.',buttons:['OK']});}
      finally{updateClosePending=false;}
    }
  });
  await window.loadURL(origin+'/?desktop=1#home');
  updates.start();
}
app.on('window-all-closed',()=>{ownedServer?.bridge.shutdown();ownedServer?.server.close();app.quit();});
