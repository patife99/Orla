'use strict';
// Coordinates updates without changing gameplay settings or terminating a run.
// The server gate is held before arming and remains held until process exit.
function createUpdateLifecycle({updater,isBusy,canInstall,pauseLaunches,resumeLaunches,quit,log=()=>{}}){
  let checking=null,installing=false;
  async function status(){return{...updater.status(),gameActive:!!(await isBusy()),installSupported:!!canInstall(),installing};}
  function check(){
    if(checking)return checking;
    if(installing)return Promise.reject(Error('update_busy'));
    checking=(async()=>{let state=await updater.check();if(state.state==='available')state=await updater.download();return state;})();
    checking.finally(()=>{checking=null;}).catch(()=>{});
    return checking;
  }
  async function install(){
    if(installing)throw Error('update_busy');
    if(!canInstall())throw Error('update_install_unavailable');
    installing=true;let gated=false;
    try{if(await isBusy())throw Error('game_session_active');if(updater.status().state!=='staged')throw Error('update_not_staged');await pauseLaunches();gated=true;await updater.armForExit();await quit();return updater.status();}
    catch(error){installing=false;if(gated)resumeLaunches();throw error;}
  }
  return{status,check,install,start(){check().catch(error=>log(error.code||error.message||'update_failed'));}};
}
module.exports={createUpdateLifecycle};
