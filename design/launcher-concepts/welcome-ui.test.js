'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
const edge=path.join(process.env['ProgramFiles(x86)']||'C:\\Program Files (x86)','Microsoft','Edge','Application','msedge.exe');
test('the first start shows the setup notice once, with reports on, and remembers it was seen',{skip:process.platform!=='win32'||!fs.existsSync(edge)},async()=>{
  const {chromium,expect}=require('@playwright/test'),browser=await chromium.launch({executablePath:edge,headless:true});
  try{
    const page=await browser.newPage({viewport:{width:1360,height:900},reducedMotion:'reduce'}),errors=[];page.on('pageerror',error=>errors.push(error.message));
    let community={linked:false,optIn:false,reports:true,secureStorage:true,link:{status:'idle'}},config={...require('./engine').defaults};const consents=[];
    const snapshot=()=>({config,limits:{warmWorkers:16},active:null,last:null,history:[],home:'C:\\Orla-test',engine:{exists:false},gameExists:false,presenceAvailable:false});
    await page.addInitScript(()=>{window.orlaDesktop={steamStatus:async()=>({installed:false}),updateStatus:async()=>({state:'not_configured',configured:false,currentVersion:'0.3.3'}),communityLinkStart:async()=>({linked:false,link:{status:'pending'}})};});
    await page.route('**/*',async route=>{
      const request=route.request(),url=new URL(request.url());if(url.origin!=='http://orla.test')return route.abort();
      const json=value=>route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(value)});const pathname=url.pathname;
      if(pathname==='/api/bootstrap')return json({product:'Orla Aurora',token:'test',version:'0.3.3',...snapshot()});
      if(pathname==='/api/status')return json(snapshot());
      if(pathname==='/api/community/status')return json(community);
      if(pathname==='/api/community/consent'){const enabled=request.postDataJSON().enabled;consents.push(enabled);community={...community,reports:enabled};return json(community);}
      if(pathname==='/api/config'){config=request.postDataJSON();return json({config});}
      if(pathname.startsWith('/api/'))return route.fulfill({status:404,contentType:'application/json',body:'{"error":"not_found"}'});
      const alias=pathname==='/'?'index.html':pathname.endsWith('orla-mark.png')?'assets/orla-mark.png':pathname.slice(1),file=path.resolve(__dirname,alias),relative=path.relative(__dirname,file);if(relative.startsWith('..')||!fs.existsSync(file))return route.abort();
      const contentType=({'.js':'text/javascript','.css':'text/css','.html':'text/html','.png':'image/png'})[path.extname(file)]||'application/octet-stream';return route.fulfill({status:200,contentType,body:fs.readFileSync(file)});
    });
    await page.goto('http://orla.test/');
    const panel=page.locator('#panel');await expect(panel).toBeVisible();await expect(page.locator('#panel-title')).toHaveText('Antes de jogar');
    const reports=panel.locator('[data-welcome-reports]');await expect(reports).toHaveAttribute('aria-checked','true');
    await expect(panel.locator('[data-toggle="presence"]')).toHaveAttribute('aria-checked','true');await expect(panel.locator('[data-community="link"]')).toBeEnabled();
    await reports.click();await expect(panel.locator('[data-welcome-reports]')).toHaveAttribute('aria-checked','false');assert.deepEqual(consents,[false]);
    await panel.locator('[data-welcome-reports]').click();await expect(panel.locator('[data-welcome-reports]')).toHaveAttribute('aria-checked','true');
    if(process.env.ORLA_WELCOME_SHOT)await page.screenshot({path:process.env.ORLA_WELCOME_SHOT});
    await panel.locator('.dialog-done').click();await expect(panel).toBeHidden();await expect.poll(()=>config.welcomed).toBe(true);
    await page.reload();await expect(page.locator('.aurora-tabs')).toBeVisible();await expect(panel).toBeHidden();assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});
