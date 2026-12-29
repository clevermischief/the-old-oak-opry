import { syncedWords } from "/synced.js";
import { createPhonePlayer, privateOption, privateStream } from "/phone-player.js";
const el=id=>document.getElementById(id);
export async function call(path,body){
  const options={redirect:"error",cache:"no-store"};
  if(body!==undefined)Object.assign(options,{method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(body)});
  const res=await fetch("/api/direct"+path,options);
  const data=await res.json();
  if(!res.ok)throw Error(data.error || "The library request failed.");
  return data;
}
export function choices(select,accounts,initial,empty){
  select.replaceChildren(new Option(empty,""),...accounts.map(a=>new Option(a.label,a.id)));
  if(initial && !accounts.some(a=>a.id===initial))select.add(new Option("Disconnected listener · choose a replacement",initial));
  select.value=initial || "";
}
function message(text){el("status").textContent=text;}
function button(text,run){
  const b=document.createElement("button");b.type="button";b.textContent=text;
  b.onclick=async()=>{b.disabled=true;try{await run();await refresh();}catch(e){message(e.message);}finally{b.disabled=false;}};return b;
}
async function refresh(){
  const data=await call("");
  data.accounts=data.accounts.filter(a=>a.protocol!=="music");
  el("sync-every").hidden=data.accounts.length<2;
  el("accounts").replaceChildren(...data.accounts.map(a=>{
    const row=document.createElement("div"),name=document.createElement("p");
    name.textContent=a.label+" · "+a.books+(a.books===1?" book":" books")+(a.issue?" · "+a.issue:"")+" · "+syncedWords(a.sync);
    row.append(name,button("Sync books",async()=>{const r=await call("/accounts/"+a.id+"/sync",{});message(r.books+" books synced.");}),
      button("Remove account",async()=>{if(confirm("Disconnect "+a.label+" and retire their personal addresses?"))await call("/accounts/"+a.id+"/remove",{});}));
    return row;
  }));
  choices(el("default"),data.accounts,data.default,"Single account or explicit assignment");
}
if(el("connect")){
  const form=el("connect");let verified="";
  form.oninput=()=>{verified="";el("submit").textContent="Verify account";};
  form.onsubmit=async e=>{
    e.preventDefault();const data=Object.fromEntries(new FormData(form));el("submit").disabled=true;
    try{
      if(!verified){const r=await call("/verify",data);verified=r.user;el("submit").textContent="Connect "+r.label;return;}
      const r=await call("/accounts",{...data,user:verified});form.reset();verified="";el("submit").textContent="Verify account";
      await refresh();const result=await call("/accounts/"+r.id+"/sync",{});message(result.books+" books synced.");await refresh();
    }catch(error){message(error.message);}finally{el("submit").disabled=false;}
  };
  form.removeAttribute("inert");
  const every=el("sync-every");
  every.onclick=async()=>{
    every.disabled=true;message("Syncing every listener…");
    try{const r=await call("/sync",{});message(r.synced+(r.synced===1?" listener":" listeners")+" synced · "+r.books+(r.books===1?" book":" books")+(r.failed.length?" · not synced: "+r.failed.join(", "):""));await refresh();}
    catch(e){message(e.message);}finally{every.disabled=false;}
  };
  el("default").onchange=()=>call("/assign",{account:el("default").value || null}).catch(e=>message(e.message));
  refresh().catch(e=>message(e.message));
}
function clock(seconds){
  const n=Math.floor(seconds);
  return Math.floor(n/60)+":"+String(n%60).padStart(2,"0");
}
function liveControls(session,error){
  const group=document.createElement("fieldset"), label=document.createElement("legend");
  label.textContent=session.account+" · "+clock(session.position)+" / "+clock(session.duration);
  group.append(label);
  const post=action=>call("/sessions/"+session.id,action).catch(e=>{error.textContent=e.message;});
  function action(name,command){
    const button=document.createElement("button");button.type="button";button.textContent=name;
    button.onclick=()=>post(command);group.append(button);
  }
  action(session.paused?"Resume":"Pause",session.paused?"play":"pause");
  if(session.music){
    const music=session.music;
    action("Previous track","previous");action("Next track","next");
    const list=document.createElement("select");list.setAttribute("aria-label","Play track");
    music.tracks.forEach((title,i)=>list.add(new Option((i+1)+". "+title,i)));
    list.value=String(music.index);list.onchange=()=>post({track:Number(list.value)});group.append(list);
    action(music.shuffle?"Turn shuffle off":"Shuffle tracks",{shuffle:!music.shuffle});
    const repeat=document.createElement("select");repeat.setAttribute("aria-label","Repeat");
    for(const [value,text] of [["off","Repeat off"],["selection","Repeat selection"],["track","Repeat track"]])repeat.add(new Option(text,value));
    repeat.value=music.repeat;repeat.onchange=()=>post({repeat:repeat.value});group.append(repeat);
    return group;
  }
  action("Back 30 seconds",{relative:-30});action("Forward 30 seconds",{relative:30});
  const speed=document.createElement("select");speed.setAttribute("aria-label","Listening speed for "+session.account);
  for(const n of [.5,.75,1,1.25,1.5,1.75,2]) speed.add(new Option(n+"×",n));
  speed.value=session.speed;speed.onchange=()=>post({speed:Number(speed.value)});group.append(speed);
  if(session.chapters.length){
    const chapters=document.createElement("select");chapters.setAttribute("aria-label","Jump to chapter for "+session.account);
    chapters.add(new Option("Jump to chapter",""));
    session.chapters.forEach(([name,start])=>chapters.add(new Option(name+" · "+clock(start),start)));
    chapters.onchange=()=>{if(chapters.value!=="")post({seek:Number(chapters.value)});};group.append(chapters);
  }
  const jump=document.createElement("form"),at=document.createElement("input"),go=document.createElement("button");
  at.type="text";at.placeholder="Minutes:seconds";at.setAttribute("aria-label","Book time for "+session.account);
  go.textContent="Go to time";jump.className="inline-form";jump.append(at,go);
  jump.onsubmit=e=>{
    e.preventDefault();
    if(!/^\d+:[0-5]\d$/.test(at.value)){error.textContent="Enter minutes and seconds, for example 25:30.";return;}
    const [minutes,seconds]=at.value.split(":").map(Number);
    post({seek:minutes*60+seconds});
  };
  group.append(jump);return group;
}
// Sessions identify listeners by display name. If that leaves a choice, keep the title alone.
function currentPart(book, listener, sessions) {
  const account = listener ? book.accounts.find(a => a.id === listener) : book.accounts.length === 1 && book.accounts[0];
  if (!account || book.accounts.filter(a => a.label === account.label).length !== 1) return {};
  const matching = sessions.filter(s => s.account === account.label);
  if (matching.length !== 1) return {};
  const { music, chapters, position } = matching[0];
  if (music) return { track: music.tracks[music.index] };
  return { chapter: chapters.findLast(([, start]) => start <= position)?.[0] };
}

export function bookSheet(book){
  const dialog=document.createElement("dialog");dialog.className="sheet";
  const title=document.createElement("h2");title.textContent=book.title;
  const select=document.createElement("select");select.setAttribute("aria-label","Listener");choices(select,book.accounts,"","Use speaker assignment");
  const field=document.createElement("input");field.readOnly=true;field.setAttribute("aria-label","Stream address");
  const player=document.createElement("audio");player.controls=true;player.setAttribute("aria-label","Listen on this device");
  const error=document.createElement("p");let selection=0;
  const phonePlayer=createPhonePlayer(player,{onError:msg=>{error.textContent=msg;},onStop:()=>{listenBtn.textContent="Listen on this device";}});
  const listenBtn=document.createElement("button");listenBtn.type="button";listenBtn.className="primary";listenBtn.textContent="Listen on this device";
  listenBtn.onclick=()=>{
    if(!field.value)return;
    if(phonePlayer.isActive()){phonePlayer.stop();listenBtn.textContent="Listen on this device";return;}
    error.textContent="";phonePlayer.start(field.value,privacy.checked);listenBtn.textContent="Stop listening on this device";
  };
  async function change(){
    const token=++selection;contents.hidden=true;contents.replaceChildren();phonePlayer.stop();listenBtn.textContent="Listen on this device";field.value="";
    if(!privacy.checked)phonePlayer.describe(book);
    try{const address=select.value?(await call("/books/"+book.id+"/address",{account:select.value})).address:book.address;
      if(selection!==token)return;
      field.value=new URL(address,location.href).href;player.preload="none";player.src=privacy.checked?privateStream(field.value):field.value;
      const prefix=select.value ? "/accounts/"+encodeURIComponent(select.value) : "";
      loadDetails(prefix,token);
      copy.textContent=select.value?"Copy address for "+select.selectedOptions[0].textContent:"Copy title address";
    }catch(e){error.textContent=e.message;}
  }
  select.onchange=change;
  const copy=document.createElement("button");copy.textContent="Copy address";
  copy.onclick=async()=>{if(!field.value)return;try{await navigator.clipboard.writeText(field.value);error.textContent="Address copied.";}catch{field.focus();field.select();}};
  const done=document.createElement("button");done.textContent="Done";done.onclick=()=>dialog.close();
  const about=document.createElement("p");about.textContent=book.details.description || "";
  const facts=document.createElement("p");
  facts.textContent=[(book.details.authors || []).join(", "),(book.details.narrators || []).join(", "),book.details.seconds ? (book.details.approximate?"About ":"")+clock(book.details.seconds) : ""].filter(Boolean).join(" · ");
  const contents=document.createElement("details");contents.hidden=true;
  const live=document.createElement("div");
  let timer;
  async function poll(){
    const token=selection;
    try{
      const sessions=(await call("/sessions")).filter(s=>s.book===book.id);
      if(!dialog.open)return;
      if(token===selection&&!privacy.checked)phonePlayer.describe(book,currentPart(book,select.value,sessions));
      if(!live.contains(document.activeElement) || document.activeElement?.tagName==="BUTTON"){
        live.replaceChildren(...sessions.map(s=>liveControls(s,error)));
      }
    }catch(e){if(dialog.open)error.textContent=e.message;}
    if(dialog.open)timer=setTimeout(poll,1500);
  }
  const listener=document.createElement("label");listener.textContent="Listener for this address";listener.append(select);
  const panel=document.createElement("div");panel.className="stack";
  const source=document.createElement("p"),icon=document.createElement("img");
  icon.src="/"+encodeURIComponent(book.integration)+".png";icon.alt="";icon.width=24;icon.height=24;
  source.append(icon,document.createTextNode(" "+book.editions[0].source));
  const playLabel=document.createElement("label");playLabel.textContent="Listen on this device";playLabel.append(player);
  panel.append(title,source,facts,about,contents,listener,field,copy,listenBtn,playLabel,live,error,done);
  const privacy=privateOption(listenBtn);
  privacy.onchange=()=>{phonePlayer.stop();player.hidden=privacy.checked;change();};
  async function loadDetails(prefix,token){
    try{
      const data=await call(prefix+"/books/"+book.id+"/details");
      if(selection!==token || !dialog.open)return;
      if(data.description)about.textContent=data.description;
      if(data.tracks){
        const summary=document.createElement("summary"),list=document.createElement("ol");summary.textContent="Tracks";
        for(const track of data.tracks){const row=document.createElement("li");row.textContent=track.title+(track.duration_seconds==null?"":" · "+clock(track.duration_seconds));list.append(row);}
        contents.append(summary,list);contents.hidden=false;contents.open=true;
      }
      if(data.chapters?.length){
        const summary=document.createElement("summary"),list=document.createElement("ol");summary.textContent="Chapters";
        data.chapters.forEach(([name,start])=>{const row=document.createElement("li");row.textContent=name+" · "+clock(start);list.append(row);});
        contents.append(summary,list);contents.hidden=false;
      }
    }catch(e){if(selection===token && dialog.open)error.textContent=e.message;}
  }
  dialog.append(panel);document.body.append(dialog);dialog.showModal();change();poll();
  dialog.onclose=()=>{clearTimeout(timer);selection++;phonePlayer.dispose();dialog.remove();};
}
