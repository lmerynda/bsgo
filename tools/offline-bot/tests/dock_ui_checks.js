// Runs the side panel's inline script against a fake DOM and fake fetch; never opens a browser or sends input.
// Usage: node dock_ui_checks.js <dock.html> <scenario>
const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict');
const html=fs.readFileSync(process.argv[2],'utf8'),scenario=process.argv[3];
const script=[...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].at(-1)[1];

class Element {
  constructor(tag,id){this.tag=tag;this.id=id;this.children=[];this.own='';this.hidden=false;this.disabled=false;this.checked=false;
    this.className='';this.dataset={};this.style={};this.attrs={};this.listeners={};this.classes=new Set();
    this.classList={add:n=>this.classes.add(n),remove:n=>this.classes.delete(n),contains:n=>this.classes.has(n),
      toggle:(n,on)=>(on?this.classes.add(n):this.classes.delete(n),on)};}
  get textContent(){return this.own+this.children.map(c=>c.textContent).join('');}
  set textContent(v){this.own=String(v);this.children=[];}
  set innerHTML(v){this.own='';this.children=[];}
  append(...nodes){for(const n of nodes)this.children.push(typeof n==='string'?text(n):n);}
  querySelector(sel){const match=c=>sel.startsWith('.')?c.className.split(' ').includes(sel.slice(1)):c.tag===sel;
    for(const c of this.children){if(match(c))return c;const d=c.querySelector?.(sel);if(d)return d;}return null;}
  setAttribute(n,v){this.attrs[n]=String(v);}
  addEventListener(type,fn){(this.listeners[type]||=[]).push(fn);}
  fire(type){for(const fn of this.listeners[type]||[])fn({target:this});}
}
const text=v=>({textContent:String(v)});
const elements={};
function el(id){return elements[id]||=new Element('div',id);}
// Build the static children the script queries inside each key button.
for(const [action,key] of [['scan_view','F9'],['approach','F10'],['auto_scan','F11'],['npc_fight','F9'],['scan_field',''],['auto_mine',''],['spectris_farm','F9']]){
  const b=el('k-'+action),label=new Element('span'),kbd=new Element('kbd'),small=new Element('small');
  label.className='label';kbd.own=key;b.children=[label,kbd,small];}
{const b=el('k-pause'),label=new Element('span'),kbd=new Element('kbd');label.className='label';kbd.own='F8';b.children=[label,kbd];}
for(const id of ['c-safe','c-corridor','c-heading','c-point'])el(id).tag='input';
for(const step of ['select','check','fire','watch','pause']){const li=new Element('li');li.dataset.step=step;el('npc-loop').children.push(li);}
const loopNow=()=>el('npc-loop').children.filter(li=>li.classes.has('now')).map(li=>li.dataset.step);

// Server state the fake fetch serves; scenarios mutate these between polls.
const S={startup:null,actions:null,dock:{hotkeys:{sequence:0,last:null,registered:{F8:true,F9:true,F10:true,F11:true}},window:{mode:'beside_right'}},
  game:{ship:{},target:{present:false}},npc:{environment:'simulation',input_authorized:false,phase:'idle',pass_number:0},
  today:{day:'2026-10-12',mining:{runs:0,minutes:0,rocks:0,rocks_per_hour:null,resources:{}},
    npc:{runs:4,kills:31,bursts:168,engaged:40,skipped:9,seconds:3840,cubits:7534,
    last_run:{kills:7,bursts:42,seconds:725,ended:true}}},down:false,replies:{}};
const posts=[];
async function fakeFetch(url,options={}){
  if(S.down)throw new Error('connection refused');
  if(options.method==='POST'){const body=JSON.parse(options.body);posts.push({url,body});
    if(url==='/api/mining-resources'){S.actions={...S.actions,mining_resources:body.resources};
      return {json:async()=>({accepted:true,resources:body.resources})};}
    if(url==='/api/auto-repair'){S.actions={...S.actions,auto_repair:body.enabled};
      return {json:async()=>({accepted:true,enabled:body.enabled})};}
    const reply=S.replies[body.action]||{accepted:true};
    if(body.action==='enable_manual_actions' && reply.accepted){S.startup={...S.startup,action_control:{enabled:true,paused:false}};
      if(S.actions)S.actions={...S.actions,paused:false};}
    return {json:async()=>reply};}
  const row={'/api/startup':S.startup,'/api/manual-actions':S.actions,'/api/dock':S.dock,'/api/game-state':S.game,'/api/npc-farm':S.npc,'/api/today':S.today}[url];
  if(row===undefined)throw new Error('unexpected '+url);
  return {json:async()=>JSON.parse(JSON.stringify(row))};
}
const ctx=vm.createContext({document:{getElementById:el,createElement:tag=>new Element(tag),createTextNode:text},
  fetch:fakeFetch,AbortController,setTimeout:()=>0,clearTimeout:()=>{},setInterval:()=>0,window:{open(){}},console,Date});
const flush=async()=>{for(let i=0;i<30;i++)await new Promise(r=>setImmediate(r));};
const poll=async()=>{await ctx.refresh();await flush();};
const read=expr=>{const v=vm.runInContext(expr,ctx);return v===undefined?v:JSON.parse(JSON.stringify(v));}; // copy out of the vm realm
const click=async id=>{el(id).fire('click');await flush();};
const tick=id=>{el(id).checked=true;el(id).fire('change');};
const press=async action=>{S.dock.hotkeys.sequence+=1;S.dock.hotkeys.last={sequence:S.dock.hotkeys.sequence,action};await poll();};
const starts=()=>posts.filter(p=>p.body.action==='start');
const status=()=>({title:el('title').textContent,line:el('line').textContent,badge:el('badge').textContent,
  act:el('stateaction').hidden?null:el('stateaction').textContent,actDisabled:el('stateaction').disabled,notice:el('notice').textContent});
const small=action=>el('k-'+action).querySelector('small').textContent;
const pressed=action=>el('k-'+action).attrs['aria-pressed'];

// Fixtures
const connected=(control={enabled:true,paused:false})=>({phase:'connected',retry_available:false,
  game:{startup_layout:{control_supported:true},client_size:[2560,1440]},features:{mining:{enabled:true}},action_control:control});
const idleRoutine={available:true,ready:true,active:false};
const readyActions=(extra={})=>({actual_mode:'manual',mode_pending:false,paused:false,server_monotonic:100,
  ownership:{owner:null,state:'idle'},
  visible_assessment_context:{token:'vis-1',context_key:'scene-A',expires_at:115},
  assessment_context:{token:'tgt-1',context_key:'portrait-A',expires_at:115,wheel_point:[1200,700]},
  routines:{scan_nearby_unscanned:{...idleRoutine},approach_current_target:{...idleRoutine},auto_scan_selected:{...idleRoutine},npc_fight:{...idleRoutine}},...extra});
async function boot(startup,actions){S.startup=startup;S.actions=actions;vm.runInContext(script,ctx);await flush();}

const scenarios={
  async stop_movement_sends_one_brake_request_while_paused(){
    await boot(connected({enabled:false,paused:true}),readyActions({paused:true}));
    S.replies.stop_movement={accepted:true,reason:'stop_movement_sent'};
    assert.equal(el('k-stop-movement').disabled,false);
    await click('k-stop-movement');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'stop_movement'}}]);
    assert.equal(status().notice,'Page Down sent. Check ship speed.');
  },
  async spectris_farm_starts_without_a_token_and_its_graph_follows_the_loop(){
    // No still-scene token: the ship is parked by the player and the farm reads its own images.
    await boot(connected(),readyActions({visible_assessment_context:null,routines:{...readyActions().routines,spectris_farm:{...idleRoutine}}}));
    await click('m-spectris');
    assert.equal(small('spectris_farm'),'Ready · Platforms, Drones');
    el('t-Platforms').checked=false;el('t-Platforms').fire('change');await poll();
    assert.equal(small('spectris_farm'),'Ready · Drones');
    posts.length=0;await click('k-spectris_farm');
    const start=posts.find(row=>row.body.action==='start');
    assert.deepEqual(start.body,{action:'start',routine:'spectris_farm',request:{targets:['Drones']}});
    const loop={step:'firing',engaged:{left:'platform',right:'platform'},counts:{platforms:3,drones:1,clicks:12},
      limits:{platform_hp:1250,drone_max_hp:1000},decisions:[{at:1,kind:'platform_fired',side:'left',slot:4,distance:2494},
      {at:2,kind:'platform_fired',side:'right',slot:5,distance:2617}]};
    S.actions=readyActions({ownership:{owner:'spectris_farm',state:'active'},routines:{...readyActions().routines,
      spectris_farm:{...idleRoutine,active:true,state:'active',loop}}});await poll();
    assert.equal(el('graph-title').textContent,'Spectris farm loop');
    assert.deepEqual(el('graph').children.filter(b=>b.classes.has('now')).map(b=>b.dataset.step),['firing']);
    assert.equal(el('graph-goal').textContent,'Rockets on left platform · right platform · wait for a kill');
    assert.equal(el('graph-stats').textContent,'3 platforms · 1 drone · 12 clicks');
    assert.match(el('graph-trail').children[0].children[1].textContent,/Launcher 5 at the right platform · 2,617 m/);
  },
  async gemino_mode_farms_blue_npcs_of_any_hp(){
    // Live in Gemino the prey are Colonial NPCs under blue labels; the user fires at all of them.
    const farm=(extra={})=>readyActions({visible_assessment_context:null,routines:{...readyActions().routines,
      spectris_farm:{...idleRoutine,...extra}},...(extra.active?{ownership:{owner:'spectris_farm',state:'active'}}:{})});
    await boot(connected(),farm());
    await click('m-gemino');
    assert.equal(el('m-gemino').attrs['aria-pressed'],'true');
    assert.equal(el('k-spectris_farm').hidden,false);assert.equal(el('farmpick').hidden,true);
    assert.equal(el('k-spectris_farm').children[0].textContent,'Gemino farm');
    assert.equal(small('spectris_farm'),'Ready · blue NPCs, any HP');
    assert.equal(status().line,'Press F9 to start Gemino farm.');
    await press('scan_view');
    assert.deepEqual(posts.at(-1),{url:'/api/manual-actions',body:{action:'start',routine:'spectris_farm',
      request:{targets:['Drones'],prey:'blue',max_hp:1000000}}});
    // Live: a Gemino run arming (no loop yet, the last run's result Spectris) flipped the panel to
    // Spectris farm, and the next F9 started a Spectris run.
    S.actions=farm({active:true,state:'arming',loop:null,
      result:{state:'canceled',probe_evidence:{loop:{limits:{prey:'yellow'}}}}});await poll();
    assert.equal(el('m-gemino').attrs['aria-pressed'],'true');assert.equal(el('k-spectris_farm').children[0].textContent,'Gemino farm');
    // A panel reloaded during a blue run comes up in Gemino farm, not Spectris farm.
    await click('m-mining');
    S.actions=farm({active:true,state:'active',loop:{step:'look',limits:{prey:'blue'},decisions:[]}});await poll();
    assert.equal(el('m-gemino').attrs['aria-pressed'],'true');assert.equal(el('m-spectris').disabled,true);
  },
  async bonamist_mode_farms_its_platform_and_drones_under_2000_hp(){
    // Live in Bonamist (2026-11-24): one platform and yellow High-Efficiency Hunter Drones of 1650 HP.
    const farm=(extra={})=>readyActions({visible_assessment_context:null,routines:{...readyActions().routines,
      spectris_farm:{...idleRoutine,...extra}},...(extra.active?{ownership:{owner:'spectris_farm',state:'active'}}:{})});
    await boot(connected(),farm());
    await click('m-bonamist');
    assert.equal(el('m-bonamist').attrs['aria-pressed'],'true');
    assert.equal(el('k-spectris_farm').hidden,false);assert.equal(el('farmpick').hidden,true);
    assert.equal(el('k-spectris_farm').children[0].textContent,'Bonamist farm');
    assert.equal(small('spectris_farm'),'Ready · platform, drones under 2,000 HP');
    assert.equal(status().line,'Press F9 to start Bonamist farm.');
    await press('scan_view');
    assert.deepEqual(posts.at(-1),{url:'/api/manual-actions',body:{action:'start',routine:'spectris_farm',
      request:{targets:['Platforms','Drones'],prey:'yellow',max_hp:2000,platform_hp:4250,all_rockets:true}}});
    // A panel reloaded during a Bonamist run comes up in Bonamist farm; a plain Spectris run does not.
    await click('m-mining');
    S.actions=farm({active:true,state:'active',loop:{step:'look',limits:{prey:'yellow',drone_max_hp:2000},decisions:[]}});await poll();
    assert.equal(el('m-bonamist').attrs['aria-pressed'],'true');assert.equal(el('m-spectris').disabled,true);
    S.actions=farm({active:true,state:'active',loop:{step:'look',limits:{prey:'yellow',drone_max_hp:1000},decisions:[]}});await poll();
    assert.equal(el('m-spectris').attrs['aria-pressed'],'true');
  },
  async spectris_mode_is_its_own_activity(){
    const farm=(extra={})=>readyActions({visible_assessment_context:null,routines:{...readyActions().routines,
      spectris_farm:{...idleRoutine,...extra}},...(extra.active?{ownership:{owner:'spectris_farm',state:'active'}}:{})});
    await boot(connected(),farm());
    // Asteroids hides the farm; Spectris farm hides the asteroid keys, checks and scan list.
    assert.equal(el('k-spectris_farm').hidden,true);assert.equal(el('farmpick').hidden,true);
    await click('m-spectris');
    assert.equal(el('m-spectris').attrs['aria-pressed'],'true');assert.equal(el('m-mining').attrs['aria-pressed'],'false');
    for(const a of ['scan_view','approach','auto_scan','scan_field','auto_mine']) assert.equal(el('k-'+a).hidden,true,a);
    assert.equal(el('minepick').hidden,true);assert.equal(el('checksec').hidden,true);assert.equal(el('findsec').hidden,true);
    assert.equal(el('npcsec').hidden,true);
    assert.equal(el('k-spectris_farm').hidden,false);assert.equal(el('farmpick').hidden,false);assert.equal(el('k-pause').hidden,false);
    assert.equal(el('graphsec').hidden,false);assert.equal(el('graph-title').textContent,'Spectris farm loop');
    assert.equal(status().line,'Press F9 to start Spectris farm.');
    assert.equal(el('hotkeys').textContent,'F8 pause · F9 Spectris farm work in game');
    // F10 is an asteroid key here; F9 starts the farm.
    S.dock.hotkeys.sequence+=1;S.dock.hotkeys.last={sequence:S.dock.hotkeys.sequence,action:'approach',key:'F10'};await poll();
    assert.equal(starts().length,0);assert.match(status().notice,/^F10 is an asteroid-mining key/);
    await press('scan_view');
    assert.deepEqual(posts.slice(-2),[{url:'/api/dock',body:{action:'claim_hotkey',sequence:S.dock.hotkeys.sequence}},
      {url:'/api/manual-actions',body:{action:'start',routine:'spectris_farm',request:{targets:['Platforms','Drones']}}}]);
    // While it runs the other modes are locked, and F9 stops it.
    S.actions=farm({active:true,state:'active'});await poll();
    assert.equal(el('m-mining').disabled,true);assert.equal(el('m-npc').disabled,true);assert.equal(el('m-spectris').disabled,false);
    assert.equal(el('t-Platforms').disabled,true,'a run takes the toggles at its start');assert.equal(el('t-Drones').disabled,true);
    await click('m-mining');assert.equal(el('m-spectris').attrs['aria-pressed'],'true');
    await press('scan_view');assert.deepEqual(posts.at(-1),{url:'/api/manual-actions',body:{action:'stop',routine:'spectris_farm',source:'F9'}});
    // A panel showing Asteroids while the farm runs (opened or reloaded meanwhile) moves to its mode.
    S.actions=farm();await poll();await click('m-mining');assert.equal(el('m-mining').attrs['aria-pressed'],'true');
    S.actions=farm({active:true,state:'active'});await poll();
    assert.equal(el('m-spectris').attrs['aria-pressed'],'true');assert.equal(el('k-spectris_farm').hidden,false);
    // Back in Asteroids the asteroid loop is drawn again.
    S.actions=farm();await poll();assert.equal(el('t-Platforms').disabled,false);await click('m-mining');
    assert.equal(el('k-auto_mine').hidden,false);assert.equal(el('k-spectris_farm').hidden,true);
    assert.equal(el('graph-title').textContent.startsWith('Auto-mine loop'),true);
  },
  async auto_repair_switch_shows_and_sets_the_one_setting(){
    // Every farm reads one auto-repair switch; the panel shows it and writes to it (as the CLI).
    await boot(connected(),readyActions({auto_repair:false}));
    assert.equal(el('auto-repair').checked,false);
    posts.length=0;el('auto-repair').checked=true;el('auto-repair').fire('change');await flush();
    assert.deepEqual(posts,[{url:'/api/auto-repair',body:{enabled:true}}]);
    await poll();assert.equal(el('auto-repair').checked,true);
  },
  async an_unreadable_hud_is_named_and_blocks_starts(){
    // Live 2026-11-26: UI Scale at 50%; the panel only said "Fresh stopped scene required".
    const hud=(reason,hull,extra={})=>readyActions({mining_resources:['Tylium'],
      routines:{...readyActions().routines,auto_mine:{...idleRoutine},spectris_farm:{...idleRoutine}},
      current_observation:{fields:{hud_scale:{valid:true,value:{scale:null,status:'unverified',reason,...extra}},
        hull_current:hull?{valid:true,value:5005}:{valid:false,value:null}}}});
    await boot(connected(),hud('hud_too_small',false,{measured:.5413}));
    let s=status();assert.equal(s.title,'HUD too small');
    assert.equal(s.line,'Unable to read the HUD: it is too small (0.54×). In the game: Options → Video → UI Scale (150% for mining).');
    assert.equal(small('auto_mine'),s.line);
    posts.length=0;await click('k-auto_mine');
    assert.equal(posts.some(row=>row.body.action==='start'),false,'no run starts on an unreadable HUD');
    S.actions=hud('hud_too_large',true,{measured:3.1});await poll();
    assert.equal(status().title,'HUD too large');assert.match(status().line,/too large \(3\.10×\)/);
    S.actions=hud('hud_bars_inconsistent',false);await poll();
    assert.equal(status().title,'Calibration error');assert.match(small('auto_mine'),/^Calibration error: /);
    S.actions=hud('own_ship_card_not_found',false);await poll();
    assert.equal(status().title,'Unable to read HUD');assert.match(small('auto_mine'),/ship card \(top left\) is not visible/);
    // A card missed while the hull still reads (a bright rock behind it) is no error.
    S.actions=hud('own_ship_card_not_found',true);await poll();
    assert.equal(status().title,'Ready');assert.equal(small('auto_mine'),'Ready · Tylium');
  },
  async mining_needs_a_resource_and_sends_the_chosen_ones(){
    // The toggles show the dashboard's one selection (the CLI's too) and write to it.
    await boot(connected(),readyActions({mining_resources:['Tylium'],routines:{...readyActions().routines,auto_mine:{...idleRoutine}}}));
    assert.equal(el('r-Tylium').checked,true);assert.equal(el('r-Water').checked,false);
    posts.length=0;el('r-Tylium').checked=false;el('r-Tylium').fire('change');await flush();
    assert.equal(posts.length,0,'an empty choice is not stored');
    assert.equal(small('auto_mine'),'Pick at least one resource to mine.');
    tick('r-Water');await flush();
    assert.deepEqual(posts,[{url:'/api/mining-resources',body:{resources:['Water']}}]);
    await poll();
    assert.equal(small('auto_mine'),'Ready · Water');
    posts.length=0;await click('k-auto_mine');
    const start=posts.find(row=>row.body.action==='start');
    assert.deepEqual(start.body.request,{resources:['Water']},'no still-scene token: the run brakes itself');
    assert.equal(start.body.routine,'auto_mine');
    // Set from the CLI: the toggles follow on the next poll.
    S.actions={...S.actions,mining_resources:['Water','Titanium']};await poll();
    assert.deepEqual(['Tylium','Water','Titanium'].map(r=>el('r-'+r).checked),[false,true,true]);
  },
  async status_not_connected(){
    await boot({phase:'not_connected',retry_available:true,reason:'game_connection_not_attached',action_control:{enabled:false}},{routines:{}});
    let s=status();assert.equal(s.title,'Waiting for game');assert.equal(s.act,'Find game window');assert.equal(s.line,'The game is not connected.');
    assert.equal(small('scan_view'),'Waiting for the game.');assert.equal(el('checksec').hidden,true);
    await click('stateaction');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'retry_connection'}}]);
    S.startup={...S.startup,retry_available:false};await poll();assert.equal(status().act,null);
  },
  async status_connecting(){
    await boot({phase:'connecting',retry_available:true,action_control:{enabled:false}},{routines:{}});
    const s=status();assert.equal(s.title,'Finding the game…');assert.equal(s.act,null);assert.equal(posts.length,0);
  },
  async status_unsupported_layout(){
    const startup=connected({enabled:false,paused:true,acknowledgment_token:'ack-1'});
    startup.game={startup_layout:{control_supported:false},client_size:[1920,1080]};
    await boot(startup,readyActions({paused:true}));
    const s=status();assert.equal(s.title,'Unknown resolution');assert.equal(s.act,'Fit game to 2560 × 1440');
    assert.match(s.line,/^Unknown resolution: the game window is 1920 × 1080/);
    assert.equal(small('scan_view'),'Unknown resolution 1920 × 1080: Actions need the game at 2560 × 1440.');assert.equal(el('checksec').hidden,true);
    assert.equal(el('rows').textContent,'Asteroids you scan will be listed here.');
    assert.equal(posts.length,0,'polling never resizes the game');
    await click('stateaction');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'fit_game_window'}}],'fit never enables actions');
  },
  async other_sizes_calibrate_then_run_scaled_routines(){
    // The startup calibration measures the HUD scale; routines with scaled readers
    // (auto-scan, Auto-fight) then run, scan-this-view and approach need 2560 × 1440.
    const startup=connected();
    const layout={control_supported:false,scaled_routines:['npc_fight','scan_selected','auto_scan_selected','scan_nearby_unscanned'],
      calibration:{status:'pending'}};
    startup.game={startup_layout:layout,client_size:[3840,2160]};
    await boot(startup,readyActions());
    assert.equal(status().title,'Calibrating HUD');assert.match(status().line,/3840 × 2160/);
    assert.equal(small('auto_scan'),'Calibrating the HUD. Keep your ship card visible.');
    layout.calibration={status:'registered',method:'measured_hud_scale',scale:1.2975};await poll();
    assert.equal(status().title,'Ready');
    assert.equal(small('auto_scan'),'Ready');
    assert.notEqual(small('scan_view'),'Actions need the game at 2560 × 1440.');
    assert.equal(small('approach'),'Actions need the game at 2560 × 1440.');
    assert.equal(el('sizehint').hidden,true,'4K full screen is a supported size');
    await click('m-npc');
    assert.equal(small('npc_fight'),'Ready');
    await click('k-npc_fight');
    assert.deepEqual(posts.at(-1),{url:'/api/manual-actions',body:{action:'start',routine:'npc_fight',request:{}}});
    // Any other size keeps offering the exact Wingman size, also once calibrated.
    S.actions=readyActions();startup.game.client_size=[3229,1828];await poll();
    assert.equal(el('sizehint').hidden,false);assert.match(el('sizetext').textContent,/3229 × 1828/);
    posts.length=0;await click('fitlink');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'fit_game_window'}}]);
  },
  async status_paused_and_enable(){
    // A normal session pause needs no separate Enable: the first start press lifts it.
    await boot(connected({enabled:false,paused:true,acknowledgment_token:'ack-7'}),readyActions({paused:true}));
    for(let i=0;i<3;i++)await poll();
    assert.equal(posts.length,0,'polling must never enable actions');
    let s=status();assert.equal(s.title,'Ready');assert.equal(s.act,null);assert.match(s.line,/F11 to auto-scan/);
    assert.equal(small('auto_scan'),'Ready');
    await click('k-auto_scan');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'enable_manual_actions',acknowledgment_token:'ack-7'}},
      {url:'/api/manual-actions',body:{action:'start',routine:'auto_scan_selected',
        request:{assessment_token:'tgt-1',supervisor_assessment:{safe_stopped_scene:true}}}}]);
    // A refused Enable never starts anything.
    posts.length=0;S.startup=connected({enabled:false,paused:true,acknowledgment_token:'ack-8'});S.actions=readyActions({paused:true});
    S.replies.enable_manual_actions={accepted:false,reason:'pause_marker_changed_refresh_acknowledgment'};await poll();
    await click('k-scan_view');assert.equal(starts().length,0);delete S.replies.enable_manual_actions;
    // An external pause switch still needs an explicit Enable.
    posts.length=0;S.startup=connected({enabled:false,paused:true,acknowledgment_token:'ack-9',global_pause_present:true});await poll();
    s=status();assert.equal(s.title,'Actions paused');assert.equal(s.act,'Enable actions');
    await click('k-scan_view');assert.equal(posts.length,0);assert.equal(status().notice,'A pause switch is on. Use Enable actions.');
    await click('stateaction');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'enable_manual_actions',acknowledgment_token:'ack-9'}}]);
    S.startup=connected({enabled:false,paused:true,acknowledgment_token:null,global_pause_present:true});await poll();
    s=status();assert.equal(s.act,'Enable actions');assert.equal(s.actDisabled,true);
  },
  async status_ready_and_active(){
    await boot(connected(),readyActions());
    let s=status();assert.equal(s.title,'Ready');assert.equal(s.act,null);assert.equal(el('checksec').hidden,false);
    assert.equal(small('scan_view'),'Ready');assert.equal(small('approach'),'Tick the approach checks first.');
    S.actions=readyActions({ownership:{owner:'scan_nearby_unscanned',state:'active'},
      routines:{...readyActions().routines,scan_nearby_unscanned:{active:true,ready:false,phase:'selecting'}}});
    await poll();
    s=status();assert.equal(s.title,'Scanning this view');assert.equal(s.badge,'▶');
    assert.equal(pressed('scan_view'),'true');assert.equal(small('scan_view'),'','the switch says it is on');
    assert.ok(el('k-scan_view').classes.has('running'));assert.equal(el('checksec').hidden,true);
    assert.equal(small('approach'),'Scanning this view is running.');
    await click('k-scan_view');
    assert.deepEqual(posts,[{url:'/api/manual-actions',body:{action:'stop',routine:'scan_nearby_unscanned',source:'panel switch'}}]);
    S.actions=readyActions({routines:{...readyActions().routines,auto_scan_selected:{active:true,waiting_for:'x'}},
      selected_scan_toggle:{attempts:3}});
    await poll();
    s=status();assert.equal(s.title,'Auto-scan on');assert.match(s.line,/3 scanned so far/);
    assert.equal(pressed('auto_scan'),'true');assert.equal(small('auto_scan'),'');
  },
  async routine_failure_is_reported_not_silent(){
    await boot(connected(),readyActions());tick('c-safe');
    // The routine fails before the next poll sees it running.
    await click('k-scan_view');assert.equal(starts().length,1);
    S.actions=readyActions({routines:{...readyActions().routines,scan_nearby_unscanned:{...idleRoutine,state:'blocked',
      error:'RuntimeError: arming_expired_before_input'}}});
    await poll();
    assert.equal(status().title,'Ready');
    assert.equal(status().notice,'Scanning this view stopped: The game window was not in front in time. Click into the game, then try again.');
    // While arming, the panel says what it is waiting for.
    S.actions=readyActions({ownership:{owner:'approach_current_target',state:'arming'},routines:{...readyActions().routines,
      approach_current_target:{...idleRoutine,active:true,state:'arming',waiting_for:'waiting_for_game_focus'}}});
    await poll();assert.equal(status().line,'Click into the game window to let it start.');
    S.actions=readyActions({ownership:{owner:'approach_current_target',state:'arming'},routines:{...readyActions().routines,
      approach_current_target:{...idleRoutine,active:true,state:'arming',
        waiting_for:"game_window_guard_failed: Target client rectangle is occluded at a sampled point (3839, 0) by 'Wingman'"}}});
    await poll();assert.equal(status().line,'"Wingman" covers the game window at 3839, 0.');
    // A routine that completes normally adds no failure notice.
    S.actions=readyActions({routines:{...readyActions().routines,approach_current_target:{...idleRoutine,state:'completed'}}});
    el('notice').textContent='';await poll();assert.equal(status().notice,'');
  },
  async npc_mode_toggle_hides_mining_and_ignores_mining_keys(){
    await boot(connected(),readyActions());tick('c-safe');
    await click('m-npc');
    assert.equal(el('m-npc').attrs['aria-pressed'],'true');assert.equal(el('m-mining').attrs['aria-pressed'],'false');
    assert.equal(el('c-safe').checked,false,'switching clears scene checks');
    for(const a of ['scan_view','approach','auto_scan']) assert.equal(el('k-'+a).hidden,true);
    assert.equal(el('k-pause').hidden,false,'F8 pause stays');
    assert.equal(el('checksec').hidden,true);assert.equal(el('findsec').hidden,true);assert.equal(el('npcsec').hidden,false);
    assert.equal(status().title,'Ready');assert.equal(small('npc_fight'),'Ready');
    assert.deepEqual(loopNow(),[],'idle loop has no active step');assert.equal(el('loop-stats').textContent,'Not running.');
    // Mining hotkeys are neither claimed nor started in NPC mode; F8 still works.
    S.dock.hotkeys.sequence+=1;S.dock.hotkeys.last={sequence:S.dock.hotkeys.sequence,action:'approach',key:'F10'};await poll();
    assert.equal(posts.length,0,'F10 is neither claimed nor started');assert.match(status().notice,/^F10 is an asteroid-mining key/);
    await press('pause');assert.equal(status().notice,'Paused with F8.');
    // F9 in NPC mode is Auto-fight: claimed, then started with no scene token.
    await press('scan_view');
    assert.deepEqual(posts.slice(-2),[{url:'/api/dock',body:{action:'claim_hotkey',sequence:S.dock.hotkeys.sequence}},
      {url:'/api/manual-actions',body:{action:'start',routine:'npc_fight',request:{}}}]);
    assert.equal(status().notice,'Auto-fight on.');
    // While running, Asteroids is locked and F9 stops it.
    S.actions=readyActions({ownership:{owner:'npc_fight',state:'active'},routines:{...readyActions().routines,
      npc_fight:{...idleRoutine,active:true,state:'active'}}});await poll();
    assert.equal(status().title,'Auto-fight on');assert.equal(el('m-mining').disabled,true);assert.equal(pressed('npc_fight'),'true');
    // The loop diagram follows the live step and shows the last check.
    const running=step=>readyActions({ownership:{owner:'npc_fight',state:'active'},routines:{...readyActions().routines,
      npc_fight:{...idleRoutine,active:true,state:'active',loop:step}}});
    S.actions=running({step:'fire',fired:3,skipped:1,checked:true,max_range:2500,gap_ms:[100,500],pause_s:[1,2],
      last:{fire:true,distance:886,reason:'target_in_range'}});await poll();
    assert.deepEqual(loopNow(),['fire']);assert.equal(el('loop-check').textContent,'886 m · in range');
    assert.equal(el('loop-select').textContent,'Squadmates in order, first in range');
    S.actions=running({step:'fire',fired:3,skipped:1,checked:true,max_range:2500,
      last:{fire:true,distance:886,reason:'target_in_range',slot:3,tried:[{slot:1,reason:'out_of_range'}]}});await poll();
    assert.equal(el('loop-select').textContent,"Squadmate 3's target");
    assert.equal(el('loop-stats').textContent,'0 kills · 0 bursts · 1 skipped');assert.equal(el('loop-skip').classes.has('hit'),false);
    // Staying on a damaged target: step 4 shows live HP; a finished target says why it moved on.
    S.actions=running({step:'watch',fired:3,skipped:1,kills:2,bursts:9,checked:true,max_range:2500,stall_s:8,
      engaged:{hp:611,max:2364,best:611},last:{fire:true,distance:1205,reason:'target_in_range'}});await poll();
    assert.deepEqual(loopNow(),['watch']);assert.equal(el('loop-watch').textContent,'HP 611 / 2,364 · dropping');
    assert.equal(el('loop-stats').textContent,'2 kills · 9 bursts · 1 skipped');
    S.actions=running({step:'fire',kills:2,bursts:10,skipped:1,checked:true,engaged:{hp:611,max:2364,best:611},
      last:{fire:true,distance:1205,reason:'target_in_range'}});await poll();
    assert.equal(el('loop-stay').classes.has('hit'),true,'re-firing at the same target lights the stay path');
    S.actions=running({step:'select',kills:3,bursts:11,skipped:1,checked:true,engaged:null,last_outcome:'killed',
      last:{fire:true,distance:1205,reason:'target_in_range'}});await poll();
    assert.equal(el('loop-pause').textContent,'Killed → back to 1');assert.equal(el('loop-watch').textContent,'HP read every 1–2 s');
    S.actions=running({step:'pause',fired:3,skipped:2,checked:true,max_range:2500,last:{fire:false,distance:null,reason:'no_target'}});await poll();
    assert.deepEqual(loopNow(),['pause']);assert.equal(el('loop-check').textContent,'No target');assert.equal(el('loop-skip').classes.has('hit'),true);
    // Squad targets: every squadmate's target checked, none close enough.
    S.actions=running({step:'pause',skipped:3,checked:true,max_range:2500,last:{fire:false,distance:4100,
      reason:'no_squad_target_in_range',tried:[{slot:1,reason:'out_of_range'},{slot:4,reason:'out_of_range'}]}});await poll();
    assert.equal(el('loop-check').textContent,'2 checked · none in range');
    S.actions=running({step:'pause',skipped:4,checked:true,last:{fire:false,reason:'no_squad_targets'}});await poll();
    assert.equal(el('loop-check').textContent,'No squadmate has a target');
    await press('scan_view');assert.deepEqual(posts.at(-1),{url:'/api/manual-actions',body:{action:'stop',routine:'npc_fight',source:'F9'}});
    // A paused session: one press enables, then starts Auto-fight.
    S.actions=readyActions({paused:true});S.startup=connected({enabled:false,paused:true,acknowledgment_token:'a'});await poll();
    await click('k-npc_fight');
    assert.deepEqual(posts.slice(-2),[{url:'/api/startup',body:{action:'enable_manual_actions',acknowledgment_token:'a'}},
      {url:'/api/manual-actions',body:{action:'start',routine:'npc_fight',request:{}}}]);
    // An external pause switch is never lifted by a start press.
    S.startup=connected({enabled:false,paused:true,acknowledgment_token:'b',global_pause_present:true});S.actions=readyActions({paused:true});await poll();
    const before=posts.length;await click('k-npc_fight');assert.equal(posts.length,before);
    assert.equal(status().notice,'A pause switch is on. Use Enable actions.');
    S.actions=readyActions();S.startup=connected();await poll();
    // Back to mining restores the keys.
    await click('m-mining');assert.equal(el('k-approach').hidden,false);assert.equal(el('npcsec').hidden,true);
    // A running mining routine blocks switching to NPC.
    S.actions=readyActions({ownership:{owner:'approach_current_target',state:'active'},routines:{...readyActions().routines,
      approach_current_target:{...idleRoutine,active:true,state:'active'}}});await poll();
    assert.equal(el('m-npc').disabled,true);await click('m-npc');assert.equal(el('m-npc').attrs['aria-pressed'],'false');
  },
  async npc_stats_show_this_run_last_run_and_today(){
    await boot(connected(),readyActions());await click('m-npc');await ctx.refreshStats();await poll();
    // Idle: the latest run from today's file, plus today's totals.
    assert.equal(el('st-run-label').textContent,'Last run');assert.equal(el('st-run').textContent,'7 kills · 42 bursts · 12m 05s');
    assert.equal(el('st-day').textContent,'31 kills · 7,534 Cubits · 1h 04m · 4 runs · 29/h');
    // Running: live counters from the loop, with a kill rate once a minute has passed.
    S.actions=readyActions({ownership:{owner:'npc_fight',state:'active'},routines:{...readyActions().routines,
      npc_fight:{...idleRoutine,active:true,state:'active',loop:{step:'watch',kills:7,bursts:42,run_seconds:725}}}});await poll();
    assert.equal(el('st-run-label').textContent,'This run');assert.equal(el('st-run').textContent,'7 kills · 12m 05s · 35/h');
    // No stats service: dashes, never invented numbers.
    S.today=undefined;S.actions=readyActions();await ctx.refreshStats();await poll();
    assert.equal(el('st-day').textContent,'—');assert.equal(el('st-run').textContent,'—');
  },
  async status_app_down(){
    await boot(connected(),readyActions());S.down=true;await poll();
    assert.equal(status().title,'App not responding');
  },
  async start_refused_until_checked(){
    // Scanning needs a fresh still view from the server, not a tick.
    await boot(connected(),readyActions({server_monotonic:120}));
    await click('k-scan_view');assert.equal(starts().length,0,'expired scene never starts');
    assert.equal(status().notice,'Waiting for a still view. Stop the ship.');
    // A tick without a fresh token does not bind and is undone.
    tick('c-safe');assert.equal(el('c-safe').checked,false);assert.match(status().notice,/No fresh still scene/);
    // Manual mode is required too.
    S.actions=readyActions({actual_mode:'automatic'});await poll();await click('k-scan_view');
    assert.equal(starts().length,0);assert.equal(status().notice,'Switch to Assist first.');
    // A server-side refusal reason is shown, not overridden.
    S.actions=readyActions({routines:{...readyActions().routines,scan_nearby_unscanned:{...idleRoutine,ready:false,reason:'image_stale'}}});
    await poll();await click('k-scan_view');assert.equal(starts().length,0);assert.equal(status().notice,'Game image is old.');
  },
  async start_scan_posts_exact_body(){
    // One press, no tick: the press binds the current still-scene token.
    await boot(connected(),readyActions());
    assert.equal(small('scan_view'),'Ready');assert.ok(el('k-scan_view').classes.has('ready'));
    await click('k-scan_view');
    assert.deepEqual(starts(),[{url:'/api/manual-actions',body:{action:'start',routine:'scan_nearby_unscanned',
      request:{assessment_token:'vis-1',supervisor_assessment:{safe_stopped_scene:true}}}}]);
    // Auto-scan binds the target assessment token.
    await click('k-auto_scan');
    assert.deepEqual(starts()[1].body,{action:'start',routine:'auto_scan_selected',
      request:{assessment_token:'tgt-1',supervisor_assessment:{safe_stopped_scene:true}}});
    // A refused start reports why.
    S.replies.start={accepted:false,reason:'image_stale'};await click('k-scan_view');
    assert.equal(starts().length,3);assert.equal(status().notice,'Game image is old.');
  },
  async start_approach_requires_all_checks_and_point(){
    await boot(connected(),readyActions({assessment_context:{token:'tgt-1',context_key:'portrait-A',expires_at:115}}));
    tick('c-safe');await click('k-approach');
    assert.equal(starts().length,0);assert.equal(status().notice,'Tick the three approach checks.');
    tick('c-corridor');tick('c-heading');await click('k-approach');assert.equal(starts().length,0);
    tick('c-point');await click('k-approach');
    assert.equal(starts().length,0);assert.equal(status().notice,'No flight point for this target.');
    S.actions=readyActions({assessment_context:{token:'tgt-1',context_key:'portrait-A',expires_at:115,wheel_point:[1200]}});await poll();
    await click('k-approach');assert.equal(starts().length,0,'malformed wheel point is refused');
    S.actions=readyActions();await poll();
    assert.equal(small('approach'),'Ready');
    await click('k-approach');
    assert.deepEqual(starts(),[{url:'/api/manual-actions',body:{action:'start',routine:'approach_current_target',
      request:{assessment_token:'tgt-1',supervisor_assessment:{clear_corridor:true,aligned_heading:true,safe_stopped_scene:true,flight_point:true}}}}]);
    for(const id of ['c-safe','c-corridor','c-heading','c-point'])assert.equal(el(id).checked,false,id);
  },
  async check_clears_on_scene_change_and_expiry(){
    await boot(connected(),readyActions());
    // Both scene keys change: the tick clears.
    tick('c-safe');S.actions=readyActions({visible_assessment_context:{token:'vis-2',context_key:'scene-B',expires_at:130},
      assessment_context:{token:'tgt-2',context_key:'portrait-B',expires_at:130,wheel_point:[1,2]}});
    await poll();
    assert.equal(el('c-safe').checked,false);assert.match(status().notice,/scene changed/);
    // Only the visible scene changes: scan is refused, the target binding survives.
    S.actions=readyActions();await poll();tick('c-safe');
    S.actions=readyActions({visible_assessment_context:{token:'vis-2',context_key:'scene-B',expires_at:130}});await poll();
    assert.equal(read('checks.visible'),null);assert.equal(read('checks.target.token'),'tgt-1');
    // Server time passes expires_at: everything clears.
    S.actions=readyActions();await poll();el('c-safe').checked=false;el('c-safe').fire('change');tick('c-safe');
    assert.equal(read('checks.visible.token'),'vis-1');
    S.actions=readyActions({server_monotonic:115});await poll();
    assert.equal(el('c-safe').checked,false);assert.deepEqual(read('checks'),{visible:null,target:null});
    await click('k-approach');assert.equal(starts().length,0,'expired approach ticks never start');
    // Missing server time also drops the binding.
    S.actions=readyActions();await poll();tick('c-safe');S.actions=readyActions({server_monotonic:null});await poll();
    assert.equal(el('c-safe').checked,false);
  },
  async hotkeys_never_replay_and_route(){
    S.dock.hotkeys.sequence=5;S.dock.hotkeys.last={sequence:5,action:'scan_view'};
    await boot(connected(),readyActions({ownership:{owner:'scan_nearby_unscanned',state:'active'},
      routines:{...readyActions().routines,scan_nearby_unscanned:{active:true}}}));
    await poll();assert.equal(posts.length,0,'presses before load are never replayed');assert.equal(read('seenHotkey'),5);
    await press('scan_view');
    assert.deepEqual(posts,[{url:'/api/dock',body:{action:'claim_hotkey',sequence:6}},
      {url:'/api/manual-actions',body:{action:'stop',routine:'scan_nearby_unscanned',source:'F9'}}]);
    S.actions=readyActions();await poll();
    await press('scan_view');
    assert.deepEqual(starts().map(p=>p.body.request.assessment_token),['vis-1']);
    await poll();assert.equal(starts().length,1,'one press starts once');
    // An expired scene is refused with the reason.
    S.actions=readyActions({server_monotonic:120});await poll();
    await press('scan_view');assert.equal(starts().length,1);assert.match(status().notice,/^F9: Waiting for a still view/);
    S.actions=readyActions();await poll();
    // A press another panel already claimed is never acted on here.
    S.replies.claim_hotkey={accepted:false,reason:'hotkey_press_already_handled'};
    tick('c-safe');await press('scan_view');assert.equal(starts().length,1,'unclaimed press never starts');
    assert.equal(el('c-safe').checked,true,'an unclaimed press leaves this panel untouched');
    delete S.replies.claim_hotkey;
    // F8 shows a notice and clears checks, never POSTing a start.
    const before=posts.length;tick('c-safe');await press('pause');
    assert.equal(posts.length,before);assert.equal(status().notice,'Paused with F8.');assert.equal(el('c-safe').checked,false);
    // A press arriving with a scene change binds the new scene, never the old token.
    S.actions=readyActions({visible_assessment_context:{token:'vis-2',context_key:'scene-B',expires_at:130},
      assessment_context:{token:'tgt-2',context_key:'portrait-B',expires_at:130,wheel_point:[1,2]}});
    await press('scan_view');assert.deepEqual(starts().map(p=>p.body.request.assessment_token),['vis-1','vis-2']);
    // A restarted server resets the sequence; later presses still work and old ones are not replayed.
    S.dock.hotkeys={...S.dock.hotkeys,sequence:1,last:{sequence:1,action:'scan_view'}};await poll();
    assert.equal(starts().length,2);await press('scan_view');
    assert.deepEqual(starts().map(p=>p.body.request.assessment_token),['vis-1','vis-2','vis-2']);
  },
  async pause_button(){
    await boot(connected(),readyActions());tick('c-safe');await click('k-pause');
    assert.deepEqual(posts,[{url:'/api/startup',body:{action:'pause_manual_actions',source:'panel'}}]);
    assert.equal(el('c-safe').checked,false);assert.match(status().notice,/^Paused/);
  },
  async readings_unknown_show_dash(){
    const no={value:null,usable:false,reason:'image_stale'},zero={value:0,usable:false,reason:'recognition_rejected'};
    S.game={ship:{hull_current:zero,hull_max:{value:5210,usable:true},energy_current:zero,energy_max:no,speed:zero},
      target:{present:true,distance:zero,current_hp:zero,max_hp:no}};
    await boot(connected(),readyActions({routines:{...readyActions().routines,scan_nearby_unscanned:{...idleRoutine,
      visible_scan:{rows:[{status:'scanning',distance:null},{status:'selection_unverified',distance:0},{status:'mystery_state'},
        {resource:'Water',distance:812.4}]}}}}));
    await ctx.refreshGame();await poll();
    assert.equal(el('v-hull').textContent,'—');assert.equal(el('v-energy').textContent,'—');assert.equal(el('v-speed').textContent,'—');
    assert.equal(el('target').textContent,'Target · range — · HP — / —');
    const rows=el('rows').children.map(r=>r.children.map(c=>c.textContent));
    assert.deepEqual(rows,[['Scanning…',''],['Could not select',''],['Mystery state.',''],['Water','812 m']]);
    assert.equal(el('findtitle').textContent,'This view · 4 checked');
    // Usable-but-malformed values are unknown too.
    S.game={ship:{hull_current:{value:undefined,usable:true},hull_max:{value:5210,usable:true},
      energy_current:{value:'7',usable:true},speed:{value:undefined,usable:true}},target:{present:false}};
    await ctx.refreshGame();await poll();
    assert.equal(el('v-hull').textContent,'—');assert.equal(el('v-energy').textContent,'—');assert.equal(el('v-speed').textContent,'—');
    // Real zeros and readings are shown.
    S.game={ship:{hull_current:{value:2605,usable:true},hull_max:{value:5210,usable:true},energy_current:{value:1234,usable:true},
      energy_max:{value:2000,usable:true},speed:{value:0,usable:true}},
      target:{present:true,distance:{value:800,usable:true},current_hp:{value:1000,usable:true},max_hp:{value:2000,usable:true}}};
    await ctx.refreshGame();await poll();
    assert.equal(el('v-hull').textContent,'50%');assert.equal(el('v-energy').textContent,'1,234');assert.equal(el('v-speed').textContent,'0 m/s');
    assert.equal(el('target').textContent,'Target · 800 m · HP 1,000 / 2,000');
    // No game state at all.
    S.game=null;await ctx.refreshGame();await poll();
    assert.equal(el('v-hull').textContent,'—');assert.equal(el('target').textContent,'No target selected.');
  },
  async hud_scale_changed_is_named_not_no_target(){
    const mismatch={status:'mismatch',reason:'hud_layout_mismatch',message:'x'};
    S.game={ship:{},target:{present:false},hud_layout:mismatch};
    await boot(connected(),readyActions());await ctx.refreshGame();await poll();
    let s=status();assert.equal(s.title,'HUD scale changed');assert.equal(s.badge,'!');
    assert.match(s.line,/Set the in-game HUD scale back/);
    assert.equal(el('target').textContent,'Target unreadable: the HUD scale changed.');
    // Auto-fight keeps its title and shows the skip reason in plain words.
    await click('m-npc');
    S.actions=readyActions({ownership:{owner:'npc_fight',state:'active'},routines:{...readyActions().routines,
      npc_fight:{...idleRoutine,active:true,state:'active',loop:{step:'pause',checked:true,skipped:1,
        last:{fire:false,distance:null,reason:'hud_layout_mismatch'}}}}});await poll();
    s=status();assert.equal(s.title,'Auto-fight on');assert.match(s.line,/HUD scale/);
    assert.equal(el('loop-check').textContent,'HUD scale changed');
    // Once the HUD is restored, the warning goes away.
    S.actions=readyActions();S.game={ship:{},target:{present:false},hud_layout:{status:'match'}};
    await ctx.refreshGame();await poll();
    s=status();assert.equal(s.title,'Ready');assert.equal(el('target').textContent,'No target selected.');
  },
  async decision_graph_follows_the_mining_loop(){
    const graphNow=()=>el('graph').children.filter(li=>li.classes.has('now')).map(li=>li.dataset.step);
    const live=()=>el('graph').children.map(li=>li.children[1].textContent);
    const trail=()=>el('graph-trail').children.map(li=>li.children.map(c=>c.textContent).join(' '));
    const at=new Date(2026,9,29,10,15,7).getTime()/1000;
    const limits={resources:['Tylium','Titanium'],fire_on:1000,stop_at:700,max_target_distance:3500,roam_distance:1000};
    const mining=(loop,extra={})=>readyActions({ownership:{owner:'auto_mine',state:'active'},routines:{...readyActions().routines,
      auto_mine:{...idleRoutine,active:true,state:'active',loop:{limits,mined:{},yield:{},scans:0,moves:0,decisions:[],...loop}},...extra}});
    // Idle: the Auto-mine graph, short names only (the rules are tooltips), nothing lit.
    await boot(connected(),readyActions({routines:{...readyActions().routines,auto_mine:{...idleRoutine}}}));
    assert.equal(el('graphsec').hidden,false);assert.equal(el('graph-title').textContent,'Auto-mine loop');
    assert.deepEqual(el('graph').children.map(li=>li.dataset.step),['choosing','scanning','turning','roaming','approaching','mining','collecting']);
    assert.deepEqual(el('graph').children.map(li=>li.children[0].textContent),['Pick','Scan','Turn','Move','Approach','Mine','Collect']);
    assert.deepEqual(el('graph').children.map(li=>[li.className,li.style.gridColumn]),[['node main','1'],
      ['node branch down','1'],['node branch left','2'],['node branch left','3'],['node main','2'],['node main','3'],['node main last','4']],
      'left to right, fallbacks in a row from Pick');
    assert.equal(el('graph').style.gridTemplateColumns,'repeat(4,minmax(0,1fr))');
    assert.equal(el('graph').children[0].title,'Click a scanned chosen rock within 2,000 m');
    assert.deepEqual(live(),['','','','','','',''],'no reading while idle');
    assert.deepEqual(graphNow(),[]);assert.equal(el('graph-goal').hidden,true);
    // Approaching: that box lit with its range, the mini goal says from where to where, the trail says why.
    S.actions=mining({step:'approaching',distance:1350,target:{resource:'Tylium',distance:1840},scans:1,
      decisions:[{at,kind:'no_scanned_rock'},{at:at+4,kind:'scanned',found:3,far:1},
        {at:at+6,kind:'picked',resource:'Tylium',distance:1840,approach:true}]});await poll();
    assert.deepEqual(graphNow(),['approaching']);
    assert.equal(el('graph-goal').textContent,'Close in on the Tylium rock · 1,350 m → 700 m');
    assert.deepEqual(live(),['','','','','1,350 m','','']);assert.equal(el('graph-goal').hidden,false);
    assert.equal(el('graph').children[0].title,'Click a scanned Tylium, Titanium rock within 3,500 m');
    assert.deepEqual(trail(),['10:15:13 Picked Tylium at 1,840 m → approach','10:15:11 Scan found 3 rocks · 1 out of range',
      '10:15:07 No scanned rock in reach → scan']);
    assert.equal(el('graph-stats').textContent,'0 mined · 0 rocks scanned here · 0 moves');
    // A rock given up on the approach shows that exit; the others stay out of sight.
    S.actions=mining({step:'choosing',decisions:[{at,kind:'skipped',step:'approaching',outcome:'not_closing',resource:'Tylium'}]});await poll();
    const exits=el('graph').children.filter(li=>li.children[2]).map(li=>[li.dataset.step,li.children[2].classes.has('hit')]);
    assert.deepEqual(exits,[['approaching',true],['mining',false]]);
    assert.equal(trail()[0],'10:15:07 Gave up the Tylium rock: not closing in');
    // Mining with a yield, then the game losing focus.
    S.actions=mining({step:'mining',hp:4200,resource:'Titanium',mined:{Tylium:1},yield:{Tylium:7873},
      decisions:[{at,kind:'mined',resource:'Tylium',amount:7873}]});await poll();
    assert.deepEqual(graphNow(),['mining']);assert.equal(el('graph-goal').textContent,'Break the Titanium rock · HP 4,200');
    assert.equal(el('graph-stats').textContent,'1 Tylium (+7,873) · 0 rocks scanned here · 0 moves');assert.equal(trail()[0],'10:15:07 Mined Tylium +7,873');
    // Looking around: the Turn box shows which view is next; the trail says when it went all around.
    S.actions=mining({step:'turning',spot:{turns:2,scanned:17},decisions:[{at,kind:'turned',view:3,around:false},
      {at:at+9,kind:'none_after_scan',turns:8,scanned:24}]});await poll();
    assert.deepEqual(graphNow(),['turning']);assert.equal(live()[2],'View 4');
    assert.equal(el('graph-goal').textContent,'Turn to view 4 · 17 rocks scanned here');
    assert.deepEqual(trail(),['10:15:16 Nothing left after 8 turns · 24 scanned here → move','10:15:07 Turned to view 3']);
    S.actions=mining({step:'waiting_for_game_focus'});await poll();
    assert.deepEqual(graphNow(),[]);assert.equal(el('graph-goal').textContent,'Wait for the game window to be in front');
    // Ended: the last run's loop stays, with why it ended.
    S.actions=readyActions({routines:{...readyActions().routines,auto_mine:{...idleRoutine,state:'recorded',
      result:{reason:'no_targets_in_reach',probe_evidence:{loop:{step:'ended',reason:'no_targets_in_reach',limits,mined:{Tylium:2},yield:{},scans:4,moves:5,
        decisions:[{at,kind:'ended',reason:'no_targets_in_reach'}]}}}}}});await poll();
    assert.equal(el('graph-title').textContent,'Auto-mine loop · last run');assert.deepEqual(graphNow(),[]);
    assert.equal(el('graph-goal').textContent,'Ended: No targets in reach.');
    // Scan field draws its own loop; a run ended for lack of dense rocks lights that exit.
    S.actions=readyActions({ownership:{owner:'scan_field',state:'active'},routines:{...readyActions().routines,
      scan_field:{...idleRoutine,active:true,state:'active',loop:{step:'moving',cycle:2,scans:7,moves:2,resources:{Water:3},
        limits:{max_distance:1000},decisions:[{at,kind:'heading',rocks:6}]}}}});await poll();
    assert.equal(el('graph-title').textContent,'Scan field loop');assert.deepEqual(graphNow(),['moving']);
    assert.equal(el('graph-goal').textContent,'Move about 1,000 m to a new view');
    assert.equal(el('graph-stats').textContent,'2 views · 7 scans · 2 moves · 3 Water');assert.equal(trail()[0],'10:15:07 Heading for 6 rocks');
    S.actions=readyActions({routines:{...readyActions().routines,scan_field:{...idleRoutine,state:'recorded',
      result:{probe_evidence:{loop:{step:'ended',reason:'no_dense_rocks_to_move_toward',limits:{max_distance:1000},
        decisions:[{at,kind:'ended',reason:'no_dense_rocks_to_move_toward'}]}}}}}});await poll();
    assert.equal(el('graph').children[1].children[2].classes.has('hit'),true);
    // Hidden in NPC mode.
    await click('m-npc');assert.equal(el('graphsec').hidden,true);
  },
};

if(!scenarios[scenario]){console.error('unknown scenario '+scenario+'; known: '+Object.keys(scenarios).join(', '));process.exit(2);}
scenarios[scenario]().then(()=>console.log('ok '+scenario)).catch(error=>{console.error(error);process.exitCode=1;});
