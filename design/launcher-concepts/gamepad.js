'use strict';
(()=>{
  let previous=[],repeatAt=0,previousDirection='',wasConnected=false;
  function controls(){const root=document.querySelector('dialog[open]')||document;return [...root.querySelectorAll('button:not(:disabled),a[href],input:not(:disabled)')].filter(e=>e.getClientRects().length&&!e.closest('[hidden]'));}
  function key(value){document.activeElement?.dispatchEvent(new KeyboardEvent('keydown',{key:value,bubbles:true,cancelable:true}));}
  function move(direction){
    const focused=document.activeElement;
    if(focused?.matches('[data-select-key][aria-expanded=true]')){key({up:'ArrowUp',down:'ArrowDown',left:'Home',right:'End'}[direction]);return;}
    const candidates=controls();if(!candidates.length)return;
    if(!candidates.includes(focused)){(document.querySelector('dialog[open]')?candidates[0]:(document.querySelector('[data-launch]:not(:disabled)')||candidates[0])).focus();return;}
    const current=focused.getBoundingClientRect(),x=current.left+current.width/2,y=current.top+current.height/2;
    const scored=candidates.filter(e=>e!==focused).map(e=>{const r=e.getBoundingClientRect(),dx=r.left+r.width/2-x,dy=r.top+r.height/2-y;const primary=direction==='left'?-dx:direction==='right'?dx:direction==='up'?-dy:dy;const cross=direction==='left'||direction==='right'?Math.abs(dy):Math.abs(dx);return {e,score:primary>6?primary+cross*2.6:Infinity};}).filter(n=>Number.isFinite(n.score)).sort((a,b)=>a.score-b.score);
    if(scored[0]){scored[0].e.focus();scored[0].e.scrollIntoView({block:'nearest',behavior:'auto'});}
  }
  function tick(now){
    const pads=[...(navigator.getGamepads?.()||[])].filter(Boolean),pad=pads.find(p=>p.mapping==='standard'),connected=!!pad;
    if(connected!==wasConnected){wasConnected=connected;window.dispatchEvent(new CustomEvent('orla-controller',{detail:{connected}}));}
    if(pad&&document.hasFocus()&&!document.hidden){
      const down=pad.buttons.map(b=>b.pressed),pressed=i=>down[i]&&!previous[i];
      const direction=down[12]||pad.axes[1]<-.55?'up':down[13]||pad.axes[1]>.55?'down':down[14]||pad.axes[0]<-.55?'left':down[15]||pad.axes[0]>.55?'right':'';
      if(direction||down.some(Boolean))document.body.classList.add('controller-mode');
      if(direction&&(direction!==previousDirection||now>=repeatAt)){move(direction);repeatAt=now+(direction===previousDirection?150:350);}
      previousDirection=direction;
      if(pressed(0)){
        const focused=document.activeElement;
        if(focused?.matches('[data-select-key]'))key('Enter');else if(focused?.matches('button,a'))focused.click();else if(focused?.matches('input'))focused.focus();else move('down');
      }
      if(pressed(1)){if(document.querySelector('[data-select-key][aria-expanded=true]'))key('Escape');else {const dialog=document.querySelector('dialog[open]');if(dialog)dialog.querySelector('.dialog-close')?.click();else document.querySelector('[data-tab="home"]')?.click();}}
      if(!document.querySelector('dialog[open]')&&(pressed(4)||pressed(5))){const tabs=[...document.querySelectorAll('.aurora-tabs [data-tab]')],index=tabs.findIndex(t=>t.getAttribute('aria-selected')==='true');tabs[(index+(pressed(5)?1:tabs.length-1))%tabs.length]?.click();}
      if(pressed(9)&&!document.querySelector('dialog[open]'))document.querySelector('[data-launch]:not(:disabled)')?.click();
      const scroll=((pad.buttons[7]?.value||0)-(pad.buttons[6]?.value||0))*14;if(Math.abs(scroll)>1)(document.querySelector('dialog[open]')||document.scrollingElement).scrollBy(0,scroll);
      previous=down;
    }else{previous=[];previousDirection='';}
    requestAnimationFrame(tick);
  }
  document.addEventListener('pointerdown',()=>document.body.classList.remove('controller-mode'));requestAnimationFrame(tick);
})();
