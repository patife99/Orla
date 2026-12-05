'use strict';
const http=require('node:http'),fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const {createBridge,ApiError}=require('./engine');
const uiIdentity=require('./ui-build');
const port=Number(process.env.ORLA_DESIGN_PORT||4173),host=`127.0.0.1:${port}`,origin=`http://${host}`;
const token=crypto.randomBytes(32).toString('hex'),bridge=createBridge();
let updatePending=false;
function setUpdatePending(enabled){if(enabled&&bridge.snapshot().active)throw new ApiError('already_running',409);updatePending=!!enabled;}
const community=require('./community-client').createCommunity({home:bridge.home});
const communityTimer=setInterval(()=>{community.pollLink().catch(()=>{});const state=bridge.snapshot();if(!state.active)community.auto(state.last).catch(()=>{});},3000);communityTimer.unref();
const files=new Map([
  ['/',['index.html','text/html; charset=utf-8']],['/index.html',['index.html','text/html; charset=utf-8']],
  ['/style.css',['style.css','text/css; charset=utf-8']],['/gta-direction.css',['gta-direction.css','text/css; charset=utf-8']],
  ['/launcher.css',['launcher.css','text/css; charset=utf-8']],['/app.js',['app.js','text/javascript; charset=utf-8']],
  ['/i18n.js',['i18n.js','text/javascript; charset=utf-8']],['/tweaks.js',['tweaks.js','text/javascript; charset=utf-8']],
  ['/components.js',['components.js','text/javascript; charset=utf-8']],['/components.css',['components.css','text/css; charset=utf-8']],
  ['/gamepad.js',['gamepad.js','text/javascript; charset=utf-8']],
  ['/community-ui.js',['community-ui.js','text/javascript; charset=utf-8']],
  ['/updater-ui.js',['updater-ui.js','text/javascript; charset=utf-8']],
  ['/node_modules/gsap/dist/gsap.min.js',['node_modules/gsap/dist/gsap.min.js','text/javascript; charset=utf-8']],
  ['/apps/orla/assets/orla-mark.png',['assets/orla-mark.png','image/png']],
  ['/favicon.ico',['assets/orla-mark.png','image/png']],
]);
function json(res,code,value){res.writeHead(code,{'Content-Type':'application/json; charset=utf-8'});res.end(JSON.stringify(value));}
async function body(req){let data='';for await(const chunk of req){data+=chunk;if(data.length>16384)throw new ApiError('request_too_large',413);}try{return JSON.parse(data||'{}');}catch{throw new ApiError('invalid_json');}}
const server=http.createServer(async(req,res)=>{
  res.setHeader('Cache-Control','no-store');res.setHeader('X-Content-Type-Options','nosniff');res.setHeader('X-Frame-Options','DENY');
  res.setHeader('Content-Security-Policy',"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com; img-src 'self' https://www.rockstargames.com; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'");
  try{
    if(req.headers.host!==host)throw new ApiError('invalid_host',403);
    if(req.headers['sec-fetch-site']==='cross-site')throw new ApiError('forbidden_origin',403);
    if(req.headers.origin&&req.headers.origin!==origin)throw new ApiError('forbidden_origin',403);
    const url=new URL(req.url,origin),route=url.pathname;
    if(route==='/api/bootstrap'&&req.method==='GET')return json(res,200,{product:'Orla Aurora',...uiIdentity,token,...bridge.snapshot()});
    if(route.startsWith('/api/')){
      if(req.headers['x-orla-token']!==token)throw new ApiError('invalid_token',403);
      if(req.method==='GET'&&route==='/api/status')return json(res,200,bridge.snapshot());
      if(req.method==='GET'&&route==='/api/community/status')return json(res,200,community.status());
      if(req.method==='GET'&&route==='/api/log')return json(res,200,bridge.readLog(url.searchParams.get('id')));
      if(req.method!=='POST')throw new ApiError('method_not_allowed',405);
      const value=await body(req);
      if(route==='/api/community/pair')return json(res,200,await community.pair(value.code));
      if(route==='/api/community/link/start')return json(res,200,await community.startLink());
      if(route==='/api/community/link/browser')return json(res,200,community.linkBrowser());
      if(route==='/api/community/link/cancel')return json(res,200,await community.cancelLink());
      if(route==='/api/community/revoke')return json(res,200,await community.revoke());
      if(route==='/api/community/consent')return json(res,200,community.consent(value.enabled));
      if(['/api/community/preview','/api/community/send'].includes(route)){
        const run=bridge.snapshot().history.find(r=>r.id===value.id);if(!run)throw new ApiError('session_missing',404);
        return json(res,200,await community[route.endsWith('/send')?'send':'preview'](run));
      }
      if(route==='/api/restart-desktop'){
        if(require.main!==module||bridge.snapshot().active)throw new ApiError('already_running',409);
        json(res,200,{restarting:true});server.close();return;
      }
      if(route==='/api/config')return json(res,200,{config:bridge.saveConfig(value)});
      if(route==='/api/run'){if(updatePending)throw new ApiError('update_applying',409);return json(res,202,{run:bridge.start(value.stage)});}
      if(route==='/api/pipelines'){if(updatePending)throw new ApiError('update_applying',409);return json(res,202,{run:bridge.pipelines(value)});}
      if(route==='/api/stop')return json(res,202,{run:bridge.stop()});
      if(route==='/api/continue')return json(res,202,{run:bridge.continueWarmup()});
      if(route==='/api/open-logs')return json(res,200,bridge.openLogs(value.id));
      throw new ApiError('not_found',404);
    }
    if(req.method!=='GET'&&req.method!=='HEAD')throw new ApiError('method_not_allowed',405);
    if(route==='/assets/gta-vi-logo.png'){const data=await bridge.logo();res.writeHead(200,{'Content-Type':'image/png'});return res.end(req.method==='HEAD'?undefined:data);}
    const file=files.get(route);if(!file)throw new ApiError('not_found',404);
    const data=await fs.promises.readFile(path.resolve(__dirname,file[0]));res.writeHead(200,{'Content-Type':file[1]});res.end(req.method==='HEAD'?undefined:data);
  }catch(error){if(!res.headersSent)json(res,error.status||500,{error:error.code||'internal_error'});else res.end();}
});
const ready=new Promise((resolve,reject)=>{server.once('error',reject);server.listen(port,'127.0.0.1',()=>{console.log(`Orla Aurora: ${origin}`);resolve(origin);});});
module.exports={server,bridge,ready,origin,setUpdatePending};
for(const signal of ['SIGINT','SIGTERM'])process.on(signal,()=>{bridge.shutdown();server.close();setTimeout(()=>process.exit(0),2000).unref();});
