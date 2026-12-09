'use strict';
// Unit-level browser doubles only: no real browser, provider, Discord or upstream traffic.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const source = fs.readFileSync(require('node:path').join(__dirname,'../src/krillion_bridge.js'),'utf8');

function harness({session={},receipt={saved:true,score:60},apiStatus=200,networkError=false,deferred=false,visibleResult=false,fallbackReceipt={saved:true,score:70}}={}) {
  class Storage {
    constructor(){this.items=new Map();}
    getItem(k){return this.items.get(k)??null;}
    setItem(k,v){this.items.set(String(k),String(v));}
    removeItem(k){this.items.delete(k);}
    key(i){return [...this.items.keys()][i]??null;}
    clear(){this.items.clear();}
    get length(){return this.items.size;}
  }
  const elements=new Map(),calls=[];
  const document={body:{append(e){elements.set(e.id,e);}},getElementById(id){return elements.get(id);},createElement(){return {style:{},textContent:''};},addEventListener(){}};
  const visible=()=>[{width:10,height:10}];
  const label={textContent:'Dive #85 complete',getClientRects:visible};
  const score={textContent:'70',getClientRects:visible};
  const catchPanel={querySelector(){return {textContent:'the catch'};},querySelectorAll(){return Array(7).fill({});}};
  const root={querySelectorAll(){return [catchPanel];}};
  const card={parentElement:root};
  const header={children:[{},label],parentElement:card,nextElementSibling:{firstElementChild:score}};
  const marker={parentElement:header,getClientRects:visible};
  document.querySelectorAll=()=>visibleResult?[marker]:[];
  const stats={sample:1,betterThan:0,dist:[1,...Array(19).fill(0)]};
  const apiResponse=new Response(JSON.stringify(stats),{status:apiStatus,headers:{'Content-Type':'application/json'}});
  let release;
  const wait = deferred?new Promise(resolve=>{release=resolve;}):Promise.resolve();
  const fetch=async (url,options={})=>{
    calls.push({url,options});
    if(url==='/_ccc/session')return Response.json({puzzle:'2026-10-08',score:null,...session});
    if(url==='/_ccc/complete')return Response.json(receipt);
    if(url==='/_ccc/fallback')return Response.json(fallbackReceipt);
    if(url==='/_ccc/progress')return Response.json({saved:true});
    if(url==='/api/today/complete'){await wait;if(networkError)throw new TypeError('fixture network failure');return apiResponse;}
    throw Error('Unexpected fixture URL');
  };
  const context={Storage,document,sessionStorage:new Storage(),history:{replaceState(){}},location:{hash:'#'+'a'.repeat(48)+'.1.signature',pathname:'/',href:'http://localhost/',origin:'http://localhost'},URL,Headers,Request,Response,console,setTimeout(fn){queueMicrotask(fn);return 1;},clearTimeout(){}};
  context.window={fetch,getComputedStyle(){return {display:'block',visibility:'visible',opacity:'1'};},localStorage:new Storage(),addEventListener(){}};
  vm.runInNewContext(source,context);
  return {...context,calls,apiResponse,release,banner:()=>elements.get('ccc-result')?.textContent};
}
const submission=JSON.stringify({date:'2026-10-08',score:60,playerId:'fixture',record:true});
const tick=()=>new Promise(resolve=>setImmediate(resolve));

test('waits for upstream response and returns the original readable Response',async()=>{
  const h=harness({deferred:true});
  const promise=h.window.fetch('/api/today/complete',{method:'POST',body:submission});
  await tick();assert.equal(h.calls.filter(c=>c.url==='/_ccc/complete').length,0);
  h.release();const response=await promise;assert.equal(response,h.apiResponse);
  assert.deepEqual(await response.clone().json(),await response.json());
  await tick();assert.equal(h.banner(),'Daily score saved: 60 points.');
  assert.equal(h.calls.filter(c=>c.url==='/api/today/complete').length,1);
});
test('a rejected response never displays a saved-score banner',async()=>{
  const h=harness({apiStatus:400,receipt:{saved:false,state:'rejected'}});
  const response=await h.window.fetch('/api/today/complete',{method:'POST',body:submission});
  assert.equal(response.status,400);await tick();assert.equal(h.banner(),'Krillion did not accept this completion. No final score has been saved.');
});
test('network uncertainty polls only local receipt status and never resubmits upstream',async()=>{
  const h=harness({networkError:true,receipt:{saved:false,state:'uncertain',pending:true}});
  await assert.rejects(h.window.fetch('/api/today/complete',{method:'POST',body:submission}));
  await tick();assert.match(h.banner(),/^Completion is pending confirmation\./);
  assert.equal(h.calls.filter(c=>c.url==='/api/today/complete').length,1);
  assert.equal(h.calls.filter(c=>c.url==='/_ccc/complete').length,3);
});
test('reload reports already saved or pending state without a new submission',async()=>{
  const saved=harness({session:{score:60}});await tick();assert.equal(saved.banner(),'Already saved: 60 points. This daily score cannot be changed.');
  const pending=harness({session:{completion_state:'uncertain'}});await tick();assert.match(pending.banner(),/^Completion is pending confirmation\./);
  assert.equal(pending.calls.filter(c=>c.url==='/api/today/complete').length,0);
});
test('progress strips answers and is flushed before the completion request',async()=>{
  const h=harness();h.window.localStorage.setItem('krillion:game:v1',JSON.stringify({date:'2026-10-08',results:[{tier:'plankton',score:10,answer:'private answer',prompt:'private prompt'}]}));
  await h.window.fetch('/api/today/complete',{method:'POST',body:submission});await tick();
  const progress=h.calls.find(c=>c.url==='/_ccc/progress');assert.ok(progress);
  assert.deepEqual(JSON.parse(progress.options.body),{date:'2026-10-08',rounds:[{tier:'plankton',score:10}]});
  assert.ok(h.calls.indexOf(progress)<h.calls.findIndex(c=>c.url==='/api/today/complete'));
});

test('eligible missing extraction uses only minimized visible result evidence once',async()=>{
  const h=harness({visibleResult:true,receipt:{saved:false,state:'accepted',fallback_available:true}});
  await h.window.fetch('/api/today/complete',{method:'POST',body:submission});await tick();
  assert.equal(h.banner(),'Daily score saved: 70 points.');
  const calls=h.calls.filter(c=>c.url==='/_ccc/fallback');assert.equal(calls.length,1);
  assert.deepEqual(JSON.parse(calls[0].options.body),{date:'2026-10-08',day_number:85,header:'Dive #85 complete',score_text:'70',round_count:7});
  await h.window.fetch('/api/today/complete',{method:'POST',body:submission});await tick();assert.equal(h.calls.filter(c=>c.url==='/_ccc/fallback').length,1);
});
test('hidden or missing result panel and ineligible states never invoke AI',async()=>{
  for(const receipt of [{saved:false,state:'rejected'},{saved:false,state:'uncertain'},{saved:false,state:'accepted',fallback_available:false}]){
    const h=harness({visibleResult:true,receipt});await h.window.fetch('/api/today/complete',{method:'POST',body:submission});await tick();assert.equal(h.calls.filter(c=>c.url==='/_ccc/fallback').length,0);
  }
  const h=harness({receipt:{saved:false,state:'accepted',fallback_available:true}});await h.window.fetch('/api/today/complete',{method:'POST',body:submission});await tick();assert.equal(h.calls.filter(c=>c.url==='/_ccc/fallback').length,0);assert.match(h.banner(),/^Completion is pending/);
});
test('reload resumes eligible missing extraction without resubmitting upstream',async()=>{
  const h=harness({visibleResult:true,session:{completion_state:'accepted',fallback_available:true},receipt:{saved:false,state:'accepted',fallback_available:true}});await tick();assert.equal(h.banner(),'Daily score saved: 70 points.');assert.equal(h.calls.filter(c=>c.url==='/api/today/complete').length,0);
});
