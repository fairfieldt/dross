const workspace = document.querySelector('#workspace'), entry = document.querySelector('#entry'), file = document.querySelector('#file'), status = document.querySelector('#status');
const windows = new Map([[0,{canvas:document.querySelector('#main')}]]);
let wasm, nextId=1, active=0, changed=false, composing=false, clipboard='', pastePending=false, opening=false;
const targets=new Map();
const decoder = new TextDecoder(), encoder = new TextEncoder();
const read = (p,n) => decoder.decode(new Uint8Array(wasm.memory.buffer,p,n));
function send(s, fn, ...args) {
    const data = encoder.encode(s), p=wasm.buffer(data.length);
    new Uint8Array(wasm.memory.buffer,p,data.length).set(data);
    wasm[fn](...args);
}
function tick(){wasm.tick()}
function positionInput(){const t=targets.get(active), c=windows.get(active)?.canvas;if(!t||!c)return;const r=c.getBoundingClientRect();entry.style.left=`${Math.min(innerWidth-1,Math.max(0,r.left+t.x*r.width/c.width))}px`;entry.style.top=`${Math.min(innerHeight-1,Math.max(0,r.top+t.y*r.height/c.height))}px`}
function activate(id){if(active!==id){wasm.focus(active,0);active=id;wasm.focus(id,1)}positionInput();entry.focus({preventScroll:true})}
function bind(id,canvas){
    const xy=e=>{const r=canvas.getBoundingClientRect();return [Math.round((e.clientX-r.left)*canvas.width/r.width),Math.round((e.clientY-r.top)*canvas.height/r.height)]};
    canvas.addEventListener('pointerdown',e=>{if(e.button!==0)return;activate(id);canvas.setPointerCapture(e.pointerId);wasm.pointer(id,...xy(e),1,0);tick();e.preventDefault()});
    canvas.addEventListener('pointermove',e=>{wasm.pointer(id,...xy(e),e.buttons&1?1:0,0);tick()});
    for(const event of ['pointerup','pointercancel'])canvas.addEventListener(event,e=>{wasm.pointer(id,...xy(e),0,0);tick()});
    canvas.addEventListener('contextmenu',e=>{e.preventDefault();activate(id);wasm.pointer(id,...xy(e),3,0);tick()});
    canvas.addEventListener('wheel',e=>{e.preventDefault();wasm.pointer(id,...xy(e),2,Math.sign(-e.deltaY)*Math.max(1,Math.round(Math.abs(e.deltaY)/(e.deltaMode===0?40:1))));tick()},{passive:false});
}
const browser={
    clock:()=>performance.now(),
    is_mac:()=>/Mac|iPhone|iPad/.test(navigator.platform)?1:0,
    text_target(id,x,y,enabled){if(enabled)targets.set(id,{x,y});else targets.delete(id);if(active===id)positionInput()},
    create(w,h,p,n,modal){const id=nextId++,wrapper=document.createElement('div'),child=document.createElement('section'),header=document.createElement('header'),label=document.createElement('span'),button=document.createElement('button'),canvas=document.createElement('canvas');child.className='child';label.textContent=read(p,n);button.textContent='×';button.setAttribute('aria-label','Close');header.append(label,button);child.append(header,canvas);wrapper.className=modal?'modal':'';wrapper.append(child);workspace.append(wrapper);canvas.width=w;canvas.height=h;windows.set(id,{canvas,wrapper,label});bind(id,canvas);button.onclick=()=>{wasm.close(id);tick()};queueMicrotask(()=>{activate(id);tick()});return id},
    destroy(id){windows.get(id)?.wrapper?.remove();windows.delete(id);targets.delete(id);if(active===id){active=0;queueMicrotask(()=>{activate(0);wasm.focus(0,1);tick()})}},
    paint(id,p,w,h){const c=windows.get(id)?.canvas;if(!c)return;if(c.width!==w)c.width=w;if(c.height!==h)c.height=h;const pixels=new Uint32Array(wasm.memory.buffer,p,w*h),image=new ImageData(w,h),rgba=new Uint32Array(image.data.buffer);for(let i=0;i<pixels.length;i++){const x=pixels[i];rgba[i]=0xff000000|((x&0xff)<<16)|(x&0xff00)|((x>>>16)&0xff)}c.getContext('2d').putImageData(image,0,0)},
    title(id,p,n){const t=read(p,n);if(!id)document.title=t;else if(windows.get(id)?.label)windows.get(id).label.textContent=t},
    cursor(id,k){const c=windows.get(id)?.canvas;if(c)c.style.cursor=['default','text','pointer','ew-resize','ns-resize','none'][k]||'default'},
    choose_file(){file.value='';file.click()},
    choose_name(p,n){const name=prompt('Download Markdown as:',read(p,n));if(name)queueMicrotask(()=>{send(name,'save_as');activate(0)})},
    download(p,n,t,len){try{const name=read(p,n),data=new Uint8Array(wasm.memory.buffer,t,len).slice(),url=URL.createObjectURL(new Blob([data],{type:'text/markdown;charset=utf-8'})),a=document.createElement('a');a.href=url;a.download=name;a.click();setTimeout(()=>URL.revokeObjectURL(url),10000);return 1}catch(error){console.error(error);return 0}},
    copy(p,n){clipboard=read(p,n);if(!clipboard)return;navigator.clipboard?.writeText(clipboard).catch(()=>{})},
    paste(id){if(pastePending)return;const deliver=s=>{send(s,'text',id,2);tick()};if(navigator.clipboard?.readText)navigator.clipboard.readText().then(deliver,()=>deliver(clipboard));else queueMicrotask(()=>deliver(clipboard))},
    warning(p,n){alert(read(p,n))},dirty(v){changed=!!v}
};
file.addEventListener('change',async()=>{const f=file.files[0];if(!f||opening)return;if(f.size>512*1024){alert('File is too large');return}opening=true;try {const name=encoder.encode(f.name),data=new Uint8Array(await f.arrayBuffer());if(changed&&!confirm('Discard unsaved changes and open another document?'))return;const p=wasm.buffer(name.length+data.length);new Uint8Array(wasm.memory.buffer,p,name.length).set(name);new Uint8Array(wasm.memory.buffer,p+name.length,data.length).set(data);wasm.open_document(name.length);}catch(error){alert(`Could not read document: ${error.message}`)}finally{opening=false;activate(0);tick()}});
function mods(e){return (e.shiftKey?1:0)|(e.ctrlKey?2:0)|(e.altKey?4:0)|(e.metaKey?8:0)}
entry.addEventListener('keydown',e=>{if(e.isComposing||composing||e.key==='Process')return;const shortcut=e.metaKey||e.ctrlKey,lower=e.key.toLowerCase();if(shortcut&&['c','x','v'].includes(lower)){if(lower==='v'){pastePending=true;setTimeout(()=>pastePending=false,200)}return}const text=(Array.from(e.key).length===1&&(!shortcut||e.getModifierState('AltGraph')))||e.key==='Dead';if(!text)e.preventDefault();send(e.key,'key',active,mods(e),e.repeat?1:0);tick()});
entry.addEventListener('keyup',e=>{if(!e.isComposing&&!composing){send(e.key,'key',active,mods(e),2);tick()}});
let committedComposition=null;
entry.addEventListener('input',e=>{if(!composing&&!e.isComposing){if(entry.value&&!(e.inputType==='insertCompositionText'&&entry.value===committedComposition))send(entry.value,'text',active,0);committedComposition=null;entry.value='';tick()}});
entry.addEventListener('compositionstart',()=>{composing=true});
entry.addEventListener('compositionupdate',e=>{send(e.data,'text',active,1);tick()});
entry.addEventListener('compositionend',e=>{composing=false;committedComposition=e.data;send('','text',active,1);if(e.data)send(e.data,'text',active,0);entry.value='';tick()});
entry.addEventListener('copy',e=>{send('c','key',active,2,0);tick();e.clipboardData.setData('text/plain',clipboard);e.preventDefault()});
entry.addEventListener('cut',e=>{send('x','key',active,2,0);tick();e.clipboardData.setData('text/plain',clipboard);e.preventDefault()});
entry.addEventListener('paste',e=>{clipboard=e.clipboardData.getData('text/plain');pastePending=true;send('v','key',active,2,0);tick();send(clipboard,'text',active,2);tick();pastePending=false;e.preventDefault()});
window.addEventListener('blur',()=>{if(wasm){wasm.focus(active,0);tick()}});
window.addEventListener('focus',()=>{if(wasm){wasm.focus(active,1);tick()}});
window.addEventListener('beforeunload',e=>{if(changed){e.preventDefault();e.returnValue=''}});
try{const response=await fetch('./oscar_scrawl_web.wasm');if(!response.ok)throw new Error(`WASM HTTP ${response.status}`);wasm=(await WebAssembly.instantiate(await response.arrayBuffer(),{browser})).instance.exports;const size=()=>[Math.max(760,workspace.clientWidth),Math.max(320,workspace.clientHeight)];bind(0,windows.get(0).canvas);wasm.init(...size());activate(0);wasm.focus(0,1);tick();status.remove();new ResizeObserver(()=>{wasm.resize(...size());tick()}).observe(workspace);setInterval(tick,50)}catch(error){status.textContent=`Scrawl could not start: ${error.message}`;console.error(error)}
