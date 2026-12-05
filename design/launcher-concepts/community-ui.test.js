'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
const edge=path.join(process.env['ProgramFiles(x86)']||'C:\\Program Files (x86)','Microsoft','Edge','Application','msedge.exe');
test('normal Your space flow links in browser, cancels, retries, translates and unlinks without changing game settings',{skip:process.platform!=='win32'||!fs.existsSync(edge)},async()=>{
  const {chromium,expect}=require('@playwright/test'),browser=await chromium.launch({executablePath:edge,headless:true});
  try{
    const page=await browser.newPage({viewport:{width:1360,height:900},reducedMotion:'reduce'}),errors=[],routes=[];page.on('pageerror',error=>errors.push(error.message));
    let community={linked:false,optIn:false,secureStorage:true,link:{status:'idle'}},starts=0,reopens=0,config={...require('./engine').defaults,welcomed:true};const original={...config};
    const snapshot=()=>({config,limits:{warmWorkers:16},active:null,last:null,history:[],home:'C:\\Orla-test',engine:{exists:false},gameExists:false,presenceAvailable:false});
    await page.addInitScript(()=>{window.orlaDesktop={steamStatus:async()=>({installed:false}),updateStatus:async()=>({state:'not_configured',configured:false,currentVersion:'0.2.5'}),communityLinkStart:async()=>fetch('/__test/start').then(r=>r.json()),communityLinkReopen:async()=>fetch('/__test/reopen').then(r=>r.json())};});
    await page.route('**/*',async route=>{
      const request=route.request(),url=new URL(request.url());if(url.origin!=='http://orla.test')return route.abort();
      const json=value=>route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(value)});const pathname=url.pathname;routes.push(pathname);
      if(pathname==='/api/bootstrap')return json({product:'Orla Aurora',token:'test',version:'0.2.5',...snapshot()});
      if(pathname==='/api/status')return json(snapshot());
      if(pathname==='/api/community/status')return json(community);
      if(pathname==='/api/config'){config=request.postDataJSON();return json({config});}
      if(pathname==='/__test/start'){starts++;community={...community,link:{status:'pending',expiresAt:new Date(Date.now()+600000).toISOString()}};return json(community);}
      if(pathname==='/__test/reopen'){reopens++;return json(community);}
      if(pathname==='/api/community/link/cancel'){community={...community,link:{status:'cancelled'}};return json(community);}
      if(pathname==='/api/community/revoke'){community={...community,linked:false,optIn:false,link:{status:'cancelled'}};return json(community);}
      if(pathname.startsWith('/api/'))return route.fulfill({status:404,contentType:'application/json',body:'{"error":"not_found"}'});
      const alias=pathname==='/'?'index.html':pathname.endsWith('orla-mark.png')?'assets/orla-mark.png':pathname.slice(1),file=path.resolve(__dirname,alias),relative=path.relative(__dirname,file);if(relative.startsWith('..')||!fs.existsSync(file))return route.abort();
      const contentType=({'.js':'text/javascript','.css':'text/css','.html':'text/html','.png':'image/png'})[path.extname(file)]||'application/octet-stream';return route.fulfill({status:200,contentType,body:fs.readFileSync(file)});
    });
    await page.goto('http://orla.test/');await page.getByRole('tab',{name:'Seu espaço',exact:true}).click();await page.getByRole('button',{name:'Conexões',exact:true}).click();
    const card=page.locator('#community-card');await expect(card).toBeVisible();await expect(page.locator('.space-content > section').first()).toHaveAttribute('id','community-card');await expect(page.locator('#community-code')).toHaveCount(0);
    await card.getByRole('button',{name:'Vincular com Fluxer',exact:true}).click();await expect(card).toContainText('Aguardando sua autorização');assert.equal(starts,1);await card.getByRole('button',{name:'Abrir navegador novamente',exact:true}).click();assert.equal(reopens,1);
    await card.getByRole('button',{name:'Cancelar vínculo',exact:true}).click();await expect(card).toContainText('Vínculo cancelado');await card.getByRole('button',{name:'Tentar novamente',exact:true}).click();assert.equal(starts,2);assert.deepEqual(config,original);assert.equal(routes.includes('/api/community/pair'),false);
    await page.locator('[data-select-key="language"]').click();await page.getByRole('option',{name:'English English',exact:true}).click();await expect(card).toContainText('Waiting for your authorization');
    community={...community,link:{status:'expired'}};await page.evaluate(()=>window.OrlaCommunity.refresh());await expect(card).toContainText('The request expired');await card.getByRole('button',{name:'Try again',exact:true}).click();
    community={...community,linked:true,optIn:false,link:{status:'complete'}};await expect(card).toContainText('Account linked');await expect(card.getByRole('switch')).toHaveAttribute('aria-checked','false');await expect(card.getByRole('button',{name:'Unlink account',exact:true})).toBeVisible();await card.getByRole('button',{name:'Unlink account',exact:true}).click();await expect(card).toContainText('Account not linked');assert.deepEqual(config,{...original,language:'en'});assert.deepEqual(errors,[]);
    community.lastReport={at:new Date().toISOString(),status:'sent'};await page.evaluate(()=>window.OrlaCommunity.refresh());await expect(card.locator('p[role="status"]').last()).toContainText('Summary sent to the private staff channel.');
  }finally{await browser.close();}
});
