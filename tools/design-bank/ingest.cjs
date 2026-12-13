// Offline build tool. Playwright is only needed by the indexer.
const {chromium} = require('playwright');
const fs = require('node:fs');
const path = require('node:path');
const {pathToFileURL} = require('node:url');
const {createHash,randomUUID} = require('node:crypto');
const sources = require('./sources.json');
const annotations = require('./annotations.json');
const bundled = process.argv[2] === '--seed';
if (!process.argv[2]) throw Error('Supply a bank directory or --seed');
const out = bundled ? path.resolve(__dirname,'../../crates/engine/src/design/seed') : path.resolve(process.argv[2]);
fs.mkdirSync(out,{recursive:true});
const manifest = path.join(out,'index.json');
const rows = new Map((!bundled && fs.existsSync(manifest) ? JSON.parse(fs.readFileSync(manifest)) : []).map(r=>[r.id,r]));
const hash = data => createHash('sha256').update(data).digest('hex');
function publish(file,data) {
  const tmp = path.join(out,randomUUID());
  fs.writeFileSync(tmp,data);
  fs.renameSync(tmp,path.join(out,file));
}
function record(meta,bytes,styles) {
  if (bytes.length < 4000 || bytes.length > 1500000) throw Error('Empty or oversized image');
  const id = 'bank-'+hash(JSON.stringify([meta.product,meta.url,meta.platform,meta.screen,meta.viewport]));
  const image = hash(bytes);
  if(annotations[image]) meta.tags += " "+annotations[image];
  const details = JSON.stringify(styles);
  const system = hash(details);
  publish(image+'.jpg',bytes);
  publish(system+'.json',details);
  rows.set(id,{...meta,id,image,system,captured:new Date().toISOString()});
  publish('index.json',JSON.stringify([...rows.values()].sort((a,b)=>a.id.localeCompare(b.id)),null,2)+'\n');
  console.log('Indexed',meta.product,meta.platform,meta.screen,meta.viewport);
}

// Only aggregate computed styles and geometry, never page copy or form values.
function measure() {
  const counts = {}, components = [];
  const properties = ['color','backgroundColor','fontFamily','fontSize','fontWeight','lineHeight','padding','gap','borderRadius','boxShadow','borderColor','letterSpacing'];
  const seen = new Set();
  let sampled=0;
  for (const node of Array.from(document.querySelectorAll('body,body *')).slice(0,5000)) {
    if(sampled>=600) break;
    const box = node.getBoundingClientRect();
    if (!box.width || !box.height || box.bottom<=0 || box.right<=0 || box.top>=innerHeight || box.left>=innerWidth) continue;
    const css = getComputedStyle(node);
    if(css.visibility!=='visible'||css.opacity==='0') continue;
    sampled++;
    for(const key of properties) {
      const value=css[key].slice(0,160);
      if(!value || ['none','normal','0px','rgba(0, 0, 0, 0)'].includes(value)) continue;
      const freq=counts[key] ||= new Map();
      freq.set(value,(freq.get(value)||0)+1);
    }
    const role=node.localName;
    if(!seen.has(role) && /^(header|nav|main|aside|section|h1|h2|p|a|button|input|footer|form|article)$/.test(role)) {
      seen.add(role);
      components.push({role,xywh:[box.x,box.y,box.width,box.height].map(Math.round),display:css.display,
        ...Object.fromEntries(['color','backgroundColor','fontFamily','fontSize','fontWeight','lineHeight','padding','borderRadius','maxWidth'].map(k=>[k,css[k].slice(0,110)]))});
    }
  }
  const values=Object.fromEntries(Object.entries(counts).map(([k,v])=>[k,[...v].sort((a,b)=>b[1]-a[1]).slice(0,6)]));
  return {method:'computed-css',viewport:[innerWidth,innerHeight],sampled,valuesWithCounts:values,components};
}
async function website(browser,[product,url,tags,selector,theme]) {
  const context=await browser.newContext({locale:'en-US',reducedMotion:'reduce',colorScheme:theme||'light',acceptDownloads:false});
  try {
    const page=await context.newPage();
    page.setDefaultTimeout(12000);
    for(const [width,height] of [[1440,900],[390,844]]) {
      await page.setViewportSize({width,height});
      const response=await page.goto(url,{waitUntil:'domcontentloaded',timeout:25000});
      if(!response?.ok()) throw Error('HTTP '+response?.status());
      const final=new URL(page.url());
      if(!bundled && (final.protocol!=='https:' || final.hostname.replace(/^www\./,'')!==new URL(url).hostname.replace(/^www\./,''))) throw Error('Unexpected redirect');
      if(theme==='dark') await page.evaluate(()=>document.documentElement.setAttribute('data-theme','dark'));
      if(selector) await page.locator(selector).first().evaluate(el=>el.scrollIntoView({behavior:'instant'}));
      await page.evaluate(()=>Promise.race([document.fonts.ready,new Promise(r=>setTimeout(r,3000))]));
      await page.waitForTimeout(1300);
      const text=await page.locator('body').innerText();
      if(text.trim().length<70 || /just a moment|access denied|verify you are human|enable javascript and cookies|captcha challenge|page not found/i.test(text.slice(0,350))) throw Error('Blocked or incomplete page');
      if(!bundled && new URL(url).pathname!=='/' && final.pathname==='/') throw Error('Redirected to homepage');
      const styles=await page.evaluate(measure);
      if(styles.sampled<5) throw Error('Too few elements');
      const bytes=await page.screenshot({type:'jpeg',quality:84,animations:'disabled',timeout:10000});
      const viewport=width===390?'mobile-web':'desktop';
      const screen=tags.split(' ')[0];
      const components=styles.components.map(c=>c.role).join(' ');
      record({product,platform:'web',url:bundled?'repo:website/index.html#'+screen:url,screen,viewport,
        tags:[tags,viewport,components,theme||''].join(' ').trim(),source:'website'},bytes,styles);
    }
  } finally {await context.close()}
}
async function listing(browser,[product,apple,google,tags],platform) {
  const context=await browser.newContext({locale:'en-US',acceptDownloads:false});
  try {
    const page=await context.newPage();
    const ios=platform==='ios';
    const url=ios?'https://apps.apple.com/us/app/id'+apple:'https://play.google.com/store/apps/details?id='+google+'&hl=en';
    let links;
    if(ios) {
      const res=await context.request.get('https://itunes.apple.com/lookup?id='+apple,{timeout:15000});
      const app=(await res.json()).results[0];
      if(app?.trackId!==apple || !app.trackName.toLowerCase().includes(product.toLowerCase())) throw Error('Unexpected App Store listing');
      links=app.screenshotUrls;
    } else {
      await page.goto(url,{waitUntil:'domcontentloaded',timeout:20000});
      if(!(await page.title()).toLowerCase().includes(product.toLowerCase())) throw Error('Unexpected Play listing');
      links=await page.locator('img[alt*="creenshot"]').evaluateAll(nodes=>nodes.map(n=>n.srcset.split(" ")[0]||n.src));
    }
    links=[...new Set(links)].filter(s=>/^https:\/\/([\w-]+\.)*(mzstatic\.com|googleusercontent\.com)\//.test(s));
    if(!links.length) throw Error('No listing images');
    let saved=0;
    for(const [i,link] of links.slice(0,4).entries()) {
      try {
        const res=await page.goto(link,{waitUntil:'load',timeout:14000});
        if(!res?.ok()||!res.headers()['content-type']?.startsWith('image/')) throw Error('No image');
        const {jpeg,palette,width,height}=await page.evaluate(async()=>{
          const img=document.images[0];
          await img.decode();
          const canvas=document.createElement('canvas');
          const scale=Math.min(1,1280/Math.max(img.naturalWidth,img.naturalHeight));
          const width=canvas.width=Math.round(img.naturalWidth*scale);
          const height=canvas.height=Math.round(img.naturalHeight*scale);
          const ctx=canvas.getContext('2d');
          ctx.drawImage(img,0,0,width,height);
          const pixels=ctx.getImageData(0,0,width,height).data;
          const counts=new Map();
          for(let j=0;j<pixels.length;j+=40){
            const color='#'+[0,1,2].map(k=>(pixels[j+k]&248).toString(16).padStart(2,'0')).join('');
            counts.set(color,1+(counts.get(color)||0));
          }
          return {jpeg:canvas.toDataURL('image/jpeg',0.9).split(',')[1],palette:[...counts].sort((a,b)=>b[1]-a[1]).slice(0,10).map(x=>x[0]),width,height};
        });
        if(width<200 || height<350) throw Error('Thumbnail too small');
        record({product,platform,url,screen:'store-'+(i+1),viewport:'mobile',tags:tags+' mobile app',source:'store-promotion'},
          Buffer.from(jpeg,'base64'),{method:'image-palette',palette,width,height});
        saved++;
      } catch(e) {console.warn(product,platform,i+1,e.message.slice(0,100))}
    }
    if (!saved) throw Error("No usable listing images");
  } finally {await context.close()}
}
(async()=>{
  if (process.argv[3] && !["web","ios","android"].includes(process.argv[3])) throw Error("Unexpected platform");
  const browser=await chromium.launch({executablePath:process.env.DESIGN_BROWSER});
  const seed=pathToFileURL(path.resolve(__dirname,'../../website/index.html')).href;
  const web=bundled?[
    ['Keel',seed,'landing hero ai workspace mac productivity call to action','.hero','light'],
    ['Keel',seed,'features browser split view ai workspace','#browser','dark'],
    ['Keel',seed,'faq accordion questions ai workspace','#faq','light']
  ]:sources.web;
  const only=process.argv[3];
  const jobs=only && only!=='web'?[]:web.map(entry=>[entry[0],()=>website(browser,entry)]);
  if(!bundled) for(const entry of sources.mobile) for(const p of ['ios','android']) if(!only||only===p) jobs.push([entry[0]+' '+p,()=>listing(browser,entry,p)]);
  let failed=0;
  async function worker(){
    while(jobs.length){
      const [label,run]=jobs.shift();
      try {await run()} catch(e){failed++;console.warn('Skipped',label,e.message.slice(0,150))}
    }
  }
  try{await Promise.all(Array.from({length:3},worker))}finally{await browser.close()}
  console.log(rows.size,'records,',failed,'failed jobs');
  if(!rows.size || (bundled&&failed)) process.exitCode=1;
  else if(bundled) require('./pack.cjs');
})().catch(e=>{console.error(e);process.exitCode=1});
