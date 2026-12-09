'use strict';
(() => {
  const capability = location.hash.slice(1) || sessionStorage.getItem('ccc-play-capability') || '';
  if(capability)sessionStorage.setItem('ccc-play-capability',capability);
  // A renewed slash link may navigate only the fragment in an existing tab.
  window.addEventListener('hashchange', () => {
    if (location.hash.slice(1) && location.hash.slice(1) !== capability) location.reload();
  });
  history.replaceState(null, '', location.pathname);
  const originalFetch = window.fetch.bind(window);
  const sessionHeaders = {Authorization: `Bearer ${capability}`};
  let acceptedDate;
  // Partition guest storage by the opaque daily session before Next hydrates.
  const partition = capability.split('.')[0];
  if (!/^[a-f0-9]{48}$/.test(partition)) {
    document.addEventListener('DOMContentLoaded', () => { document.body.textContent = 'Open your private /krillion-play link from Discord to play.'; });
    return;
  }
  let pendingProgress, progressTimer;
  async function flushProgress(){
    const latest=pendingProgress;if(!latest)return;
    try { const response=await originalFetch('/_ccc/progress',{method:'POST',headers:{...sessionHeaders,'Content-Type':'application/json'},body:JSON.stringify(latest)});if((response.ok || (response.status>=400 && response.status<500 && response.status!==429)) && pendingProgress===latest)pendingProgress=null; }
    catch {} finally { if(pendingProgress)progressTimer=setTimeout(flushProgress,5000); }
  }
  function observeProgress(k,v){
    if(k!=='krillion:game:v1')return;
    try { const state=JSON.parse(v);if(!state.date||!Array.isArray(state.results)||state.results.length>7)return;
      pendingProgress={date:state.date,rounds:state.results.map(r=>({tier:r.tier??null,score:r.score}))};
      clearTimeout(progressTimer);progressTimer=setTimeout(flushProgress,300);
    } catch {}
  }
  // The public game saves accepted/missed round results here; no answers/prompts are transmitted.
  const prefix = `ccc:${partition}:`;
  const storage = window.localStorage;
  const proto = Storage.prototype;
  const get = proto.getItem, set = proto.setItem, remove = proto.removeItem, key = proto.key, clear = proto.clear;
  const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
  const scopedKeys = () => { const found=[]; for(let i=0;i<length.call(storage);i++){const k=key.call(storage,i);if(k.startsWith(prefix))found.push(k.slice(prefix.length));}return found; };
  proto.getItem = function(k){ return this===storage ? get.call(this,prefix+k) : get.call(this,k); };
  proto.setItem = function(k,v){if(this===storage){set.call(this,prefix+k,v);observeProgress(k,v);}else set.call(this,k,v);};
  proto.removeItem = function(k){ return this===storage ? remove.call(this,prefix+k) : remove.call(this,k); };
  proto.key = function(i){ return this===storage ? scopedKeys()[i] ?? null : key.call(this,i); };
  Object.defineProperty(proto,'length',{get(){return this===storage?scopedKeys().length:length.call(this);}});
  proto.clear = function(){ if(this===storage) scopedKeys().forEach(k=>remove.call(this,prefix+k)); else clear.call(this); };
  const show = text => {
    let banner=document.getElementById('ccc-result');
    if(!banner){banner=document.createElement('div');banner.id='ccc-result';banner.style.cssText='position:fixed;bottom:0;left:0;right:0;padding:12px;background:#082b36;color:white;text-align:center;z-index:2147483647;font:14px system-ui';document.body.append(banner);}banner.textContent=text;
  };
  let fallbackStarted=false;
  // Read only the displayed result labels and count rounds, never prompt/answer text.
  function visibleEvidence(){
    const visible=e=>e && e.getClientRects().length && window.getComputedStyle(e).visibility!=='hidden' && window.getComputedStyle(e).display!=='none' && window.getComputedStyle(e).opacity!=='0';
    const markers=[...document.querySelectorAll('.ds-done-krill')].filter(visible);
    if(markers.length!==1)return;
    const header=markers[0].parentElement,card=header?.parentElement,root=card?.parentElement;
    const label=header?.children[1],score=header?.nextElementSibling?.firstElementChild;
    if(!visible(label)||!visible(score))return;
    const headerText=label.textContent.trim(),match=/^Dive #(\d+) complete$/.exec(headerText),scoreText=score.textContent.trim();
    const catches=[...(root?.querySelectorAll('section')||[])].filter(e=>e.querySelector('p span')?.textContent.trim()==='the catch');
    if(!match||!/^(?:[0-9]{1,3})$/.test(scoreText)||Number(scoreText)>700||catches.length!==1)return;
    const roundCount=catches[0].querySelectorAll('ul > li').length;
    if(roundCount!==7)return;
    return {date:acceptedDate,day_number:Number(match[1]),header:headerText,score_text:scoreText,round_count:roundCount};
  }
  async function fallback(){
    if(fallbackStarted)return false;
    const evidence=visibleEvidence();if(!evidence)return false;
    fallbackStarted=true;
    try{const response=await originalFetch('/_ccc/fallback',{method:'POST',headers:{...sessionHeaders,'Content-Type':'application/json'},body:JSON.stringify(evidence)});const receipt=await response.json();if(response.ok&&receipt.saved){show(`Daily score saved: ${receipt.score} points.`);return true;}}
    catch{}
    return false;
  }
  const ready = originalFetch('/_ccc/session',{headers:sessionHeaders}).then(async r=>{
    if(!r.ok)throw new Error('Session expired. Your next play is available after Krillion resets.');
    const session=await r.json();acceptedDate=session.puzzle;
    if(session.score!=null || ['sending','uncertain','accepted'].includes(session.completion_state)) { const announce=()=>show(session.score!=null?`Already saved: ${session.score} points. This daily score cannot be changed.`:'Completion is pending confirmation. No final score has been saved; no automatic resubmission will be made.'); if(document.body)announce();else document.addEventListener('DOMContentLoaded',announce,{once:true}); }
    if(session.fallback_available){const resume=()=>void save({date:acceptedDate});if(document.body)resume();else document.addEventListener('DOMContentLoaded',resume,{once:true});}
    return session;
  }).catch(error=>{if(document.body)show(error.message);else document.addEventListener('DOMContentLoaded',()=>show(error.message),{once:true});throw error;});
  async function save(body){
    for(let attempt=0;attempt<3;attempt++){
      try{const r=await originalFetch('/_ccc/complete',{method:'POST',headers:{...sessionHeaders,'Content-Type':'application/json'},body:JSON.stringify({date:body.date,score:Number.isInteger(body.score)?body.score:undefined})});if(!r.ok)throw new Error('Daily result not saved. Keep this page open and reopen your original private link before it expires.');const receipt=await r.json();if(receipt.saved){show(`Daily score saved: ${receipt.score} points.`);return;}if(receipt.fallback_available && await fallback())return;if(receipt.state==='rejected'){show('Krillion did not accept this completion. No final score has been saved.');return;}if(attempt===2){show('Completion is pending confirmation. No final score has been saved; no automatic resubmission will be made.');return;}await new Promise(resolve=>setTimeout(resolve,1000*(attempt+1)));}
      catch(error){if(attempt===2){show(error.message);return;}await new Promise(resolve=>setTimeout(resolve,1000*(attempt+1)));}
    }
  }
  window.fetch=async function(input,options={}){
    const target=new URL(typeof input==='string'?input:input.url,location.href);
    if(target.origin!==location.origin || !target.pathname.startsWith('/api/'))return originalFetch(input,options);
    await ready;
    options={...options,headers:new Headers(options.headers || (input instanceof Request ? input.headers : undefined))};
    options.headers.set('Authorization',`Bearer ${capability}`);
    if(target.pathname==='/api/today/complete' && typeof options.body==='string'){
      const completion=JSON.parse(options.body);
      if(completion.date!==acceptedDate)throw new Error('The puzzle changed. Use /krillion-play for the new daily puzzle.');
      // Flush progress first, then ask only about the receipt persisted by the server proxy.
      // The game receives the untouched original Response and can still read its full body.
      clearTimeout(progressTimer);await flushProgress();
      try{const response=await originalFetch(input,options);void save(completion);return response;}
      catch(error){void save(completion);throw error;}
    }
    return originalFetch(input,options);
  };
})();
