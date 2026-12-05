'use strict';
const {chromium}=require('@playwright/test'),assert=require('node:assert/strict'),{spawn}=require('node:child_process'),fs=require('node:fs'),path=require('node:path');
(async()=>{
  const evidence='P:/Orla-runtime/evidence',home='P:/Orla-runtime/ui-check-'+Date.now();fs.mkdirSync(evidence,{recursive:true});
  const server=spawn(process.execPath,['server.js'],{cwd:__dirname,env:{...process.env,ORLA_HOME:home,ORLA_DESIGN_PORT:'4175'},windowsHide:true,stdio:['ignore','pipe','pipe']});
  let browser;
  try{
    await new Promise((resolve,reject)=>{let output='';server.stdout.on('data',chunk=>{output+=chunk;if(output.includes('Orla Aurora: http://127.0.0.1:4175'))resolve();});server.once('error',reject);server.once('exit',code=>reject(Error('Server exited '+code)));});
    const base='http://127.0.0.1:4175';
    assert.equal((await fetch(base+'/api/status')).status,403);
    assert.equal((await fetch(base+'/api/bootstrap',{headers:{Origin:'https://example.com'}})).status,403);
    const badHost=await new Promise((resolve,reject)=>require('node:http').get(base+'/api/bootstrap',{headers:{Host:'attacker.invalid'}},r=>{r.resume();resolve(r.statusCode);}).on('error',reject));assert.equal(badHost,403);
    browser=await chromium.launch({channel:'msedge',headless:true});const page=await browser.newPage({viewport:{width:1440,height:1000}}),errors=[];
    page.on('pageerror',e=>{errors.push(e.message);console.error('UI error:',e.message);});
    await page.addInitScript(()=>{window.testPad=null;Object.defineProperty(navigator,'getGamepads',{value:()=>window.testPad?[window.testPad]:[]});});
    await page.goto(base);await page.waitForFunction(()=>typeof online!=='undefined'&&online);await page.getByRole('combobox',{name:'Idioma',exact:true}).waitFor();
    await page.getByRole('combobox',{name:'Idioma',exact:true}).click();await page.getByRole('option',{name:/English/}).click();
    assert.equal(await page.locator('html').getAttribute('lang'),'en');
    await page.getByRole('tab',{name:'Your space',exact:true}).click();
    const quality=page.getByRole('combobox',{name:'Quality',exact:true});await quality.focus();await page.keyboard.press('Enter');await page.keyboard.press('ArrowDown');await page.keyboard.press('Enter');
    await page.waitForFunction(()=>document.querySelector('[data-save-status]')?.textContent==='Saved');
    let bootstrap=await(await fetch(base+'/api/bootstrap')).json();assert.equal(bootstrap.config.quality,'Balanced');assert.equal(bootstrap.config.profile,'Personalizado');assert.equal(bootstrap.config.language,'en');assert.equal(await page.locator('.a-footer [data-launcher-version]').innerText(),'Orla '+require('./package.json').version);
    await page.reload();await page.getByRole('combobox',{name:'Quality',exact:true}).waitFor();assert.match(await page.getByRole('combobox',{name:'Quality',exact:true}).innerText(),/Balanced/);
    await page.getByRole('combobox',{name:'Upscaler',exact:true}).click();await page.waitForTimeout(300);assert.equal(await page.getByRole('listbox').count(),1);await page.screenshot({path:path.join(evidence,'aurora-own-selector.png'),fullPage:false});await page.keyboard.press('Escape');
    assert.equal(await page.getByRole('listbox').count(),0);
    await page.getByRole('button',{name:'Discord Rich Presence',exact:true}).hover();await page.getByRole('tooltip').waitFor();assert.equal(await page.getByRole('tooltip').innerText(),'Discord Rich Presence');
    await page.getByRole('tab',{name:'Discover',exact:true}).click();await page.waitForTimeout(450);
    const geometry=await page.evaluate(()=>({bottom:document.querySelector('.a-dock').getBoundingClientRect().bottom,height:innerHeight,overflow:document.documentElement.scrollWidth>innerWidth}));assert.equal(geometry.overflow,false);assert(geometry.height-geometry.bottom<120,JSON.stringify(geometry));
    await page.screenshot({path:path.join(evidence,'aurora-bottom-dock.png'),fullPage:true});
    // Maintenance controls can select a smaller batch, but Vamos always
    // requests a play action (whose native bridge forces full preparation).
    await page.locator('[data-panel="shaders"]').click();
    await page.getByRole('combobox',{name:'Pipeline preparation',exact:true}).click();
    await page.getByRole('option',{name:/Half of pending pipelines/}).click();
    await page.getByRole('combobox',{name:'Warm-up workers',exact:true}).click();await page.getByRole('option',{name:'4',exact:true}).click();
    await page.waitForFunction(()=>document.querySelector('[data-save-status],#save-status')?.textContent==='Saved');
    bootstrap=await(await fetch(base+'/api/bootstrap')).json();assert.equal(bootstrap.config.warmup,'half');assert.equal(bootstrap.config.warm_workers,4);assert.equal(bootstrap.active,null);
    await page.waitForFunction(()=>document.activeElement?.closest('dialog[open]'));await page.screenshot({path:path.join(evidence,'aurora-launch-warmup.png'),fullPage:false});
    await page.locator('.dialog-close').click();
    let playRequest;
    await page.route(base+'/api/run',async route=>{playRequest=route.request().postDataJSON();await route.fulfill({status:409,contentType:'application/json',body:JSON.stringify({error:'ui_test_intercepted'})});});
    await page.locator('.a-dock [data-launch]').click();
    await page.waitForFunction(()=>!submitting);assert.deepEqual(playRequest,{stage:'run'});
    assert.equal(await page.locator('[data-start-game]').count(),0);
    await page.unroute(base+'/api/run');
    await page.getByRole('tab',{name:'Your space',exact:true}).click();await page.locator('[data-space="interface"]').click();
    await page.getByRole('combobox',{name:'Orla menu',exact:true}).click();await page.getByRole('option',{name:'F3',exact:true}).click();
    await page.waitForFunction(()=>document.querySelector('[data-save-status]')?.textContent==='Saved');
    bootstrap=await(await fetch(base+'/api/bootstrap')).json();assert.equal(bootstrap.config.key_menu,'F3');assert.equal(bootstrap.config.key_hud,'F1');
    await page.screenshot({path:path.join(evidence,'aurora-hotkeys.png'),fullPage:false});
    await page.locator('[data-space="graphics"]').click();await page.getByRole('tab',{name:'Discover',exact:true}).click();
    // Exercise the same Gamepad API route as a standard/Steam-emulated controller.
    await page.evaluate(()=>{document.querySelector('[data-tab="home"]').focus();window.testPad={mapping:'standard',axes:[0,0],buttons:Array.from({length:17},()=>({pressed:false,value:0}))};});
    await page.waitForTimeout(100);await page.evaluate(()=>window.testPad.buttons[5]={pressed:true,value:1});await page.waitForTimeout(100);await page.evaluate(()=>window.testPad.buttons[5]={pressed:false,value:0});
    assert.equal(await page.locator('#tab-library').getAttribute('aria-selected'),'true');
    await page.evaluate(()=>window.testPad=null);
    await page.setViewportSize({width:390,height:844});await page.getByRole('tab',{name:'Your space',exact:true}).click();await page.getByRole('combobox',{name:'Quality',exact:true}).click();await page.waitForTimeout(250);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);await page.screenshot({path:path.join(evidence,'aurora-own-selector-mobile.png'),fullPage:false});
    // Session controls use real thresholds; this fixture never launches a process.
    const {continuation,warmProgress}=require('./engine');
    const fixture={id:'ui-fixture',action:'run',status:'running',stage:'warm',directory:'test-only',presence:'off',shaderCounts:{done:5,total:9},progress:warmProgress('PROGRESS warm 2343 4688 2000 343 9')};
    await page.evaluate(r=>{polling=true;snapshot.active={...r,config:{...config}};openPanel('session');},{...fixture,continuation:continuation(fixture)});
    assert.equal(await page.locator('[data-continue-warm]').isDisabled(),true);
    fixture.progress=warmProgress('PROGRESS warm 3097 4688 3000 97 15');
    await page.evaluate(r=>{Object.assign(snapshot.active,r);content.innerHTML=sessionMarkup();},{progress:fixture.progress,continuation:continuation(fixture)});
    assert.equal(await page.locator('[data-continue-warm]').isEnabled(),true);
    assert.match(await page.locator('.warm-continue').innerText(),/3,097 \/ 4,688 · target 2,344/);
    await page.evaluate(()=>{config.language='pt-BR';content.innerHTML=sessionMarkup();});
    assert.match(await page.locator('.warm-continue').innerText(),/3\.097 \/ 4\.688 · meta 2\.344/);
    const premature=await fetch(base+'/api/continue',{method:'POST',headers:{'X-Orla-Token':bootstrap.token,'Content-Type':'application/json'},body:'{}'});assert.equal(premature.status,409);
    await page.evaluate(()=>{snapshot.active.continuationRequested=true;content.innerHTML=sessionMarkup();});assert.equal(await page.locator('[data-continue-warm]').count(),0);
    assert.deepEqual(errors,[]);console.log('PASS: bilingual persistence, custom selector keyboard, real settings, tooltip, bottom dock, controller tabs, mobile overflow, API origin/token checks.');
  }finally{await browser?.close();server.kill();}
})().catch(error=>{console.error(error);process.exitCode=1;});
