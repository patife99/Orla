'use strict';
// Orla Select: one anchored listbox, shared by all launcher selectors.
// Values stay in the app's typed configuration; this component owns interaction only.
(()=>{
  let owner=null,menu=null,items=[],active=0,typeahead='',typingTimer;
  const reduced=()=>matchMedia('(prefers-reduced-motion: reduce)').matches||document.querySelector('.motion-control')?.getAttribute('aria-pressed')==='true';
  function close(focus=false){
    if(!owner)return;
    const previous=owner;previous.setAttribute('aria-expanded','false');previous.removeAttribute('aria-activedescendant');
    window.gsap?.killTweensOf(menu);menu?.remove();owner=null;menu=null;items=[];clearTimeout(typingTimer);typeahead='';
    if(focus&&previous.isConnected)previous.focus();
  }
  function position(){
    if(!owner||!menu)return;
    const box=owner.getBoundingClientRect(),margin=12,gap=7;
    const width=Math.min(Math.max(box.width,owner.dataset.selectKey==='language'?216:220),innerWidth-margin*2);
    menu.style.width=width+'px';
    const below=innerHeight-box.bottom-gap-margin,above=box.top-gap-margin;
    const upward=below<Math.min(menu.scrollHeight,230)&&above>below;
    const height=Math.min(menu.scrollHeight,Math.max(100,upward?above:below),330);
    menu.style.maxHeight=height+'px';menu.style.left=Math.max(margin,Math.min(box.left,innerWidth-width-margin))+'px';
    menu.style.top=(upward?box.top-gap-height:box.bottom+gap)+'px';menu.dataset.direction=upward?'up':'down';
  }
  function highlight(index){
    active=(index+items.length)%items.length;
    items.forEach((item,i)=>item.classList.toggle('is-focused',i===active));
    owner.setAttribute('aria-activedescendant',items[active].id);
    const optionBox=items[active].getBoundingClientRect(),menuBox=menu.getBoundingClientRect();
    if(optionBox.bottom>menuBox.bottom-6)menu.scrollTop+=optionBox.bottom-menuBox.bottom+6;
    else if(optionBox.top<menuBox.top+6)menu.scrollTop-=menuBox.top+6-optionBox.top;
  }
  function choose(index){
    const source=owner,value=items[index].dataset.value,key=source.dataset.selectKey;
    close(true);source.dispatchEvent(new CustomEvent('orla-select',{bubbles:true,detail:{key,value}}));
  }
  function open(button,edge){
    if(button.disabled)return;
    if(owner===button){close(true);return;}
    close();owner=button;button.focus();button.setAttribute('aria-expanded','true');
    menu=document.createElement('div');menu.className='orla-select-menu';menu.id='orla-select-list';menu.role='listbox';
    menu.setAttribute('aria-label',button.getAttribute('aria-label')||'Orla');
    const options=JSON.parse(button.dataset.options);
    options.forEach((option,index)=>{
      const item=document.createElement('div');item.role='option';item.tabIndex=-1;item.id='orla-option-'+index;
      item.className='orla-select-option';item.dataset.value=String(option.value);item.setAttribute('aria-selected',String(String(option.value)===button.dataset.value));
      const copy=document.createElement('div'),label=document.createElement('strong');label.textContent=option.label;copy.append(label);
      if(option.description){const description=document.createElement('small');description.textContent=option.description;copy.append(description);}
      item.append(copy);const check=document.createElementNS('http://www.w3.org/2000/svg','svg');check.setAttribute('viewBox','0 0 24 24');check.setAttribute('aria-hidden','true');
      const use=document.createElementNS('http://www.w3.org/2000/svg','use');use.setAttribute('href','#i-check');check.append(use);item.append(check);
      item.addEventListener('pointermove',()=>highlight(index));item.addEventListener('pointerdown',event=>event.preventDefault());item.addEventListener('click',()=>choose(index));menu.append(item);
    });
    (button.closest('dialog')||document.body).append(menu);items=[...menu.children];position();
    const selected=items.findIndex(item=>item.getAttribute('aria-selected')==='true');
    highlight(edge==='first'?0:edge==='last'?items.length-1:Math.max(0,selected));
    if(window.gsap&&!reduced())gsap.fromTo(menu,{opacity:0,y:menu.dataset.direction==='up'?5:-5},{opacity:1,y:0,duration:.16,ease:'power2.out',clearProps:'opacity,transform'});
  }
  document.addEventListener('click',event=>{const button=event.target.closest('[data-select-key]');if(button)open(button);});
  document.addEventListener('pointerdown',event=>{if(owner&&!owner.contains(event.target)&&!menu.contains(event.target))close();},true);
  document.addEventListener('keydown',event=>{
    const button=event.target.closest('[data-select-key]');if(!button)return;
    if(!owner){if(['ArrowDown','ArrowUp','Enter',' '].includes(event.key)){event.preventDefault();open(button,event.key==='ArrowUp'?'last':undefined);}return;}
    if(button!==owner)return;
    if(['ArrowDown','ArrowUp','Home','End','Enter',' ','Escape'].includes(event.key))event.preventDefault();
    if(event.key==='Escape'){close(true);return;}
    if(event.key==='Tab'){close();return;}
    if(event.key==='ArrowDown')highlight(active+1);
    else if(event.key==='ArrowUp')highlight(active-1);
    else if(event.key==='Home')highlight(0);
    else if(event.key==='End')highlight(items.length-1);
    else if(event.key==='Enter'||event.key===' ')choose(active);
    else if(event.key.length===1&&!event.ctrlKey&&!event.metaKey&&!event.altKey){
      typeahead+=event.key.toLocaleLowerCase();clearTimeout(typingTimer);typingTimer=setTimeout(()=>typeahead='',600);
      const index=items.findIndex(item=>item.querySelector('strong').textContent.toLocaleLowerCase().startsWith(typeahead));if(index>=0)highlight(index);
    }
  });
  document.addEventListener('scroll',event=>{if(owner&&!menu.contains(event.target))close();},true);
  window.addEventListener('resize',()=>close());window.addEventListener('blur',()=>close());
  window.OrlaSelect={close};
})();

// Tooltip is a real, accessible surface. No browser title bubbles.
(()=>{
  let source=null,tip=null,timer;
  function hide(){clearTimeout(timer);if(source&&tip){const ids=(source.getAttribute('aria-describedby')||'').split(' ').filter(id=>id&&id!==tip.id);if(ids.length)source.setAttribute('aria-describedby',ids.join(' '));else source.removeAttribute('aria-describedby');}window.gsap?.killTweensOf(tip);tip?.remove();source=null;tip=null;}
  function show(target){
    hide();if(!target.dataset.tooltip||target.getAttribute('aria-expanded')==='true')return;source=target;
    timer=setTimeout(()=>{
      if(!target.isConnected)return hide();tip=document.createElement('div');tip.id='orla-tooltip';tip.role='tooltip';tip.className='orla-tooltip';tip.textContent=target.dataset.tooltip;
      (target.closest('dialog')||document.body).append(tip);
      target.setAttribute('aria-describedby',((target.getAttribute('aria-describedby')||'')+' '+tip.id).trim());
      const rect=target.getBoundingClientRect(),bounds=tip.getBoundingClientRect(),below=rect.bottom+9+bounds.height<innerHeight-8;
      tip.style.left=Math.max(8,Math.min(rect.left+rect.width/2-bounds.width/2,innerWidth-bounds.width-8))+'px';tip.style.top=(below?rect.bottom+9:rect.top-9-bounds.height)+'px';
      if(window.gsap&&!matchMedia('(prefers-reduced-motion: reduce)').matches)gsap.from(tip,{opacity:0,y:below?-3:3,duration:.14});
    },300);
  }
  document.addEventListener('pointerover',e=>{const target=e.target.closest('[data-tooltip]');if(target&&target!==source)show(target);});
  document.addEventListener('pointerout',e=>{if(source&&!source.contains(e.relatedTarget))hide();});
  document.addEventListener('focusin',e=>{const target=e.target.closest('[data-tooltip]');if(target)show(target);});
  document.addEventListener('focusout',hide);document.addEventListener('pointerdown',hide);document.addEventListener('scroll',hide,true);
  document.addEventListener('keydown',e=>{if(e.key==='Escape')hide();});window.addEventListener('blur',hide);
})();
