'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
const edge=path.join(process.env['ProgramFiles(x86)']||'C:\\Program Files (x86)','Microsoft','Edge','Application','msedge.exe');
const browserAvailable=process.platform==='win32'&&fs.existsSync(edge);
const source=fs.readFileSync(path.join(__dirname,'updater-ui.js'),'utf8');
test('updater UI translates, preserves settings and disables install during a session',{skip:!browserAvailable},async()=>{
  const {chromium,expect}=require('@playwright/test');const browser=await chromium.launch({executablePath:edge,headless:true});
  try{
    const page=await browser.newPage();const errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.setContent('<html lang="pt-BR"><body><div id="view-space"><section id="steam-card"></section></div></body></html>');
    await page.evaluate(()=>{window.runConfiguration=Object.freeze({warmup:'full',fps:60});window.updateCalls=0;window.updateState={configured:false,state:'not_configured',currentVersion:'0.2.5',gameActive:false,installSupported:true};window.orlaDesktop={updateStatus:async()=>window.updateState,updateCheck:async()=>window.updateState,updateInstall:async()=>{window.updateCalls++;return{...window.updateState,state:'waiting_for_exit'};}};});
    await page.addScriptTag({content:source});await expect(page.locator('#updater-card')).toContainText('canal de atualizações ainda não foi configurado');await expect(page.locator('[data-updater="check"]')).toBeDisabled();await expect(page.locator('[data-updater="install"]')).toBeDisabled();
    await page.evaluate(()=>{document.documentElement.lang='en';});await expect(page.locator('#updater-card h3')).toHaveText('Orla updates');
    await page.evaluate(()=>{window.updateState={configured:true,state:'staged',currentVersion:'0.2.5',availableVersion:'0.2.6',gameActive:true,installSupported:true};});await expect(page.locator('#updater-card')).toContainText('Finish the session before installing');await expect(page.locator('[data-updater="install"]')).toBeDisabled();
    await page.evaluate(()=>{window.updateState.gameActive=false;});await expect(page.locator('[data-updater="install"]')).toBeEnabled();await page.locator('[data-updater="install"]').click();assert.equal(await page.evaluate(()=>window.updateCalls),1);assert.deepEqual(await page.evaluate(()=>window.runConfiguration),{warmup:'full',fps:60});
    await page.evaluate(()=>{document.querySelector('#view-space').innerHTML='<section id="steam-card"></section>';});await expect(page.locator('#updater-card')).toHaveCount(1);assert.deepEqual(errors,[]);
    await page.evaluate(()=>{window.updateState={...window.updateState,state:'error',error:'artifact_hash_mismatch'};});await expect(page.locator('#updater-card')).toContainText('The update could not be completed');await expect(page.locator('[data-updater="check"]')).toBeEnabled();
  }finally{await browser.close();}
});
