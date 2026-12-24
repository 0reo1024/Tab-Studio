import './live-input.css';
import {recordingLabel} from './live-input-model';
import type {EngineHost,NativeEngine} from './audio/native-engine';
import type {NativeFxAPI,NativePlugin} from './platform/bridge';
import {joinFrame} from './platform/frame';
import {readNamLibrary,type NamModel} from './nam-library';
import {detectPitch,noteOf,steady} from './tuner';
import {namOutputLevel} from './mixer-state';
import {type LiveChain,type LiveConfig,type LiveDevice,type LiveOverview,type LiveStatus,HISTORY_SECONDS,bufferChoices,channelChoices,readChannel,agoLabel,defaultTone,durationLabel,engineTone,frameAt,meterFill,peakDb,phraseAt,readChain,selection,songAt,takeTitle,viewRange,xAt} from './live-input-model';

/** The instrument input panel (Tauri, native engine): device and channel, meters, the
 * monitor chain (NAM amp + VST3 plugins), the last five minutes as a timeline to listen
 * back to, and takes. Engine side: src-tauri/src/live_input.rs. */
type Options={
 engine:NativeEngine;host:EngineHost;fx:NativeFxAPI|undefined;
 namModel:(id:string)=>Promise<string>;
 /** The "liveRecording" setting. */
 recording:()=>boolean;
 /** The score's own transport (so its cursor and play button follow): stop it (resolves
  * once the engine has stopped), and start it from a tick. */
 song:{pause:()=>Promise<void>;play:(tick:number)=>void};
 message:(text:string)=>void;
};
const CHAIN_KEY='tabstudio-live-chain',ON_KEY='tabstudio-live-on',A4_KEY='tabstudio-tuner-a4',HEIGHT_KEY='tabstudio-live-height';
const store={get:(k:string)=>{try{return localStorage.getItem(k);}catch{return null;}},set:(k:string,v:string|null)=>{try{if(v===null)localStorage.removeItem(k);else localStorage.setItem(k,v);}catch{}}};
const esc=(s:string)=>s.replace(/[&<>"']/g,c=>`&#${c.charCodeAt(0)};`);

export class LiveInputPanel{
 private dialog:HTMLDialogElement;private pill:HTMLButtonElement;
 private stopDesktop=document.createElement('button');
 private config:LiveConfig|undefined;private devices:LiveDevice[]=[];private asio=false;
 private status:LiveStatus|undefined;private overview:LiveOverview|undefined;private drawn:[number,number]=[0,0];
 private chain:LiveChain=readChain(store.get(CHAIN_KEY));private ids=new Map<number,string>();private norm=0;
 private models:NamModel[]=[];private plugins:NativePlugin[]=[];
 private selected:[number,number]|null=null;private drag:{from:number;x:number}|null=null;
 private levelTimer=0;private levelSync:Promise<void>|null=null;
 private timers:number[]=[];private background=0;private tuner=0;private tunerBusy=false;private readings:number[]=[];private busy=false;private songPlaying=false;private lost:string|null=null;
 constructor(private o:Options){
  this.dialog=document.createElement('dialog');this.dialog.id='live-input';this.dialog.className='live-input';this.dialog.setAttribute('aria-labelledby','live-title');
  this.dialog.innerHTML=`<div id="live-resize" class="live-resize" role="separator" tabindex="0" aria-orientation="horizontal" aria-controls="live-body" aria-label="楽器入力ウィンドウの高さ" title="上下にドラッグして高さを調整"></div><header><h2 id="live-title">楽器入力</h2><span class="live-rec" id="live-rec"></span><button type="button" class="live-close" id="live-close" aria-label="閉じる">×</button></header>
<div class="live-body" id="live-body">
<section class="live-device live-card"><div class="live-card-head"><h3>オーディオ</h3><button type="button" id="live-toggle" class="primary">入力をオン</button></div>
<div class="live-fields"><label>方式<span class="live-backend-row"><select id="live-backend"><option value="asio">ASIO</option><option value="wasapi">WASAPI（共有）</option></select><img class="live-asio-logo" src="asio/asio-compatible.svg" alt="ASIO Compatible" width="22" height="20" title="ASIO is a registered trademark of Steinberg Media Technologies GmbH."></span></label><label>出力 / ドライバ<select id="live-output"></select></label><label id="live-input-row">入力デバイス<select id="live-input-device"></select></label><label title="2つ組（3+4 など）を選ぶとステレオで録音します（モニタとアンプは最初のチャンネル）。切り替えると直近5分の録音は消えます。">入力チャンネル<select id="live-channel"></select></label><label id="live-buffer-row">バッファ<select id="live-buffer"></select></label><label title="遅延優先：プラグインの遅れを最小から始め、遅れがくり返すときだけ広げます（たまにプツッと鳴ることがあります）。安定優先：余裕を持って始め、遅れが1回でも出たら広げます。">プラグイン<select id="live-link-mode"><option value="latency">遅延優先</option><option value="stable">安定優先</option></select></label></div><p class="live-note" id="live-note"></p><button type="button" id="live-reconnect" hidden title="別のアプリにASIOドライバを渡したあと、こちらで使い直します（そのアプリの音は止まります）。">もう一度つなぐ</button></section>
<section class="live-levels live-card"><div class="live-card-head"><h3>レベル</h3><label class="live-check"><input id="live-monitor" type="checkbox">モニタ</label></div>
<div class="live-level-grid"><div class="live-meter" title="入力レベル"><span>入力</span><meter id="live-in-meter" min="0" max="1" low="0.7" high="0.9" optimum="0.5"></meter><output id="live-in-db">-∞</output></div><label>入力ゲイン<input id="live-gain" type="range" min="-20" max="30" step="0.5"><output id="live-gain-out"></output></label><label>モニタ音量<input id="live-level" type="range" min="0" max="1.5" step="0.01"></label><div class="live-meter" title="モニタ出力"><span>出力</span><meter id="live-out-meter" min="0" max="1" low="0.7" high="0.9" optimum="0.5"></meter></div></div>
<div class="live-latency-row"><button type="button" id="live-ping" title="出力（ヘッドホン端子など）から楽器入力へケーブルをつなぐと、実際の往復遅延を測れます。小さなクリック音が5回鳴ります。測った値は機器ごとに覚え、遅延表示に使います。">遅延を実測…</button><output id="live-ping-out"></output><p class="live-latency" id="live-latency"></p></div></section>
<section class="live-chain live-card"><div class="live-card-head"><h3>アンプ</h3></div><div class="live-amp"><label>NAM<select id="live-nam"></select></label><div class="live-tones"><label>Bass<input id="live-bass" type="range" min="-12" max="12" step="0.5"></label><label>Mid<input id="live-mid" type="range" min="-12" max="12" step="0.5"></label><label>Treble<input id="live-treble" type="range" min="-12" max="12" step="0.5"></label><label>Out<input id="live-out" type="range" min="-30" max="12" step="0.5"></label></div><label class="live-check"><input id="live-cab" type="checkbox">キャビネット</label></div>
<div class="live-plugins"><span class="live-sub">プラグイン</span><ol id="live-plugin-list"></ol><select id="live-plugin-add"><option value="">＋ VST3 を追加…</option></select></div></section>
<section class="live-timeline"><div class="live-timeline-head"><strong>録音</strong><span id="live-sel"></span><button type="button" id="live-tuner-open" aria-pressed="false" title="入力した楽器の音程を表示します">チューナー</button></div>
<div class="live-sources"><span class="live-row-label" title="楽器と一緒に「伴奏」ファイルへ録音する音">伴奏</span><label class="live-check" title="再生した譜面の音（バッキング・メトロノームを含む）を「伴奏」ファイルに録音します"><input id="live-score" type="checkbox">譜面の音</label><label class="live-check" title="他のアプリの音（動画・配信など。Tab Studio自身の音は除く）を「伴奏」ファイルに録音します"><input id="live-desktop" type="checkbox">デスクトップの音</label><label class="live-desktop-gain" title="デスクトップの音量（録音済みの再生と選択範囲の保存にも反映します）">デスクトップ音量<input id="live-desktop-gain" type="range" min="0" max="2" step="0.01"><output id="live-desktop-gain-out"></output></label></div>
<div class="live-tuner" id="live-tuner" hidden><div class="tuner-note"><strong id="tuner-note">–</strong><small id="tuner-octave"></small></div>
<div class="tuner-meter"><div class="tuner-scale" aria-hidden="true"><span class="tuner-tick" style="left:0">-50</span><span class="tuner-tick" style="left:25%">-25</span><span class="tuner-tick tuner-zero" style="left:50%">0</span><span class="tuner-tick" style="left:75%">+25</span><span class="tuner-tick" style="left:100%">+50</span><span class="tuner-needle" id="tuner-needle"></span></div>
<p class="tuner-read"><output id="tuner-cents"></output><output id="tuner-hz"></output></p></div>
<label class="tuner-a4">基準 A4<select id="tuner-a4">${[432,436,437,438,439,440,441,442,443,444,445,446].map(n=>`<option value="${n}">${n} Hz</option>`).join('')}</select></label></div>
<canvas id="live-canvas" height="120" aria-label="直近5分の波形。ドラッグで範囲を選択、クリックでそこから再生、ダブルクリックでフレーズを選択"></canvas>
<div class="live-transport"><div class="live-row"><span class="live-row-label">再生</span><button type="button" id="live-play">▶ 再生</button><button type="button" id="live-stop">■ 停止</button><label class="live-check"><input id="live-loop" type="checkbox">ループ</label>
<label>音<select id="live-source"><option value="wet">聴いた音</option><option value="dry">DI（素の音）</option><option value="reamp">DIを今のアンプで</option></select></label><label class="live-check" title="録音したとき譜面を再生していた位置から、譜面も一緒に鳴らします"><input id="live-song" type="checkbox">譜面も一緒に</label></div>
<div class="live-row"><span class="live-row-label">保存</span><button type="button" id="live-save">選択範囲を保存</button><span class="live-divider" aria-hidden="true"></span><select id="live-back" aria-label="さかのぼる長さ"><option value="30">30秒前から</option><option value="60" selected>1分前から</option><option value="120">2分前から</option><option value="300">5分前から</option></select><button type="button" id="live-take">保存を開始</button><span class="live-spacer"></span><button type="button" id="live-folder">保存フォルダ</button></div></div></section>
<details class="live-takes" id="live-storage"><summary>Rewind のディスク使用量と削除</summary>
<p>直近5分のメモリ上の履歴とは別に、録音はディスクにも自動保存されます。容量の上限はファイルの切り替え時と録音終了時に適用されます。</p>
<output id="live-storage-size"></output>
<button type="button" id="live-storage-refresh">更新</button>
<button type="button" id="live-storage-clear">過去の録音を削除…</button>
<div id="live-storage-confirm" hidden><p>書き込みを終えた Rewind の録音ファイルをすべて削除しますか？ 元には戻せません。書き込み中の録音、メモリ上の履歴、保存したテイクは残ります。</p>
<button type="button" id="live-storage-cancel">キャンセル</button>
<button type="button" id="live-storage-delete">削除する</button></div></details>
<details class="live-takes" id="live-takes"><summary>保存したテイク</summary><ul id="live-take-list"></ul></details>
</div>`;
  document.body.append(this.dialog);
  this.wireResize();
  this.pill=document.createElement('button');this.pill.type='button';this.pill.className='live-pill';this.pill.hidden=true;this.pill.title='楽器入力を開く';this.pill.onclick=()=>this.open();document.body.append(this.pill);
  const group=document.createElement('div');group.className='live-pill-group';
  const stop=this.stopDesktop;stop.type='button';stop.hidden=true;stop.textContent='他アプリ音だけ停止';
  stop.onclick=()=>this.run(async()=>{
   stop.disabled=true;
   try{
    await this.configure({recordDesktop:false});
    this.status=await this.invoke<LiveStatus>('live_status');this.updatePill();
   }finally{stop.disabled=false;}
  });
  group.append(this.pill,stop);document.body.append(group);
  this.wire();
 }
 private $<T extends HTMLElement=HTMLElement>(id:string){return this.dialog.querySelector<T>('#'+id)!;}
 private invoke<T>(command:string,args?:Record<string,unknown>){return this.o.host.invoke<T>(command,args);}
 private fail(e:unknown){const text=e instanceof Error?e.message:String(e);this.$('live-note').textContent=text;this.o.message(`楽器入力：${text}`);}
 private run(task:()=>Promise<unknown>){void task().catch(e=>this.fail(e));}

 private wireResize(){
  const handle=this.$('live-resize');
  const bounds=()=>{const style=getComputedStyle(this.dialog);return [parseFloat(style.minHeight),parseFloat(style.maxHeight)] as const;};
  // The dialog is bottom-anchored; moving its upper edge up increases its height.
  let drag:{id:number;y:number;height:number;previous:string}|null=null;
  const measure=()=>Math.round(this.dialog.getBoundingClientRect().height);
  const sync=()=>{
   if(!this.dialog.open)return;
   const [min,max]=bounds();
   handle.setAttribute('aria-valuemin',String(min));handle.setAttribute('aria-valuemax',String(max));
   handle.setAttribute('aria-valuenow',String(measure()));
  };
  const setHeight=(height:number)=>{
   const [min,max]=bounds();
   this.dialog.style.height=Math.min(max,Math.max(min,Math.round(height)))+'px';sync();
  };
  const save=()=>store.set(HEIGHT_KEY,this.dialog.style.height);
  const finish=(restore:boolean)=>{
   if(!drag)return;
   const {id,previous}=drag;drag=null;handle.classList.remove('dragging');
   if(restore){this.dialog.style.height=previous;sync();}
   else if(previous!==this.dialog.style.height)save();
   if(handle.hasPointerCapture(id))handle.releasePointerCapture(id);
  };
  const saved=store.get(HEIGHT_KEY);
  if(saved&&/^[1-9][0-9]{0,4}px$/.test(saved))this.dialog.style.height=saved;
  new ResizeObserver(sync).observe(this.dialog);
  window.addEventListener('resize',sync);
  handle.onpointerdown=e=>{
   if(e.button!==0||!e.isPrimary||drag)return;
   e.preventDefault();handle.setPointerCapture(e.pointerId);handle.classList.add('dragging');
   drag={id:e.pointerId,y:e.clientY,height:measure(),previous:this.dialog.style.height};
  };
  handle.onpointermove=e=>{
   if(drag?.id===e.pointerId&&e.clientY!==drag.y)setHeight(drag.height+drag.y-e.clientY);
   else if(drag?.id===e.pointerId&&this.dialog.style.height!==drag.previous){this.dialog.style.height=drag.previous;sync();}
  };
  handle.onpointerup=e=>{if(drag?.id===e.pointerId)finish(false);};
  handle.onpointercancel=handle.onlostpointercapture=e=>{if(drag?.id===e.pointerId)finish(true);};
  this.dialog.addEventListener('close',()=>finish(true));
  handle.onkeydown=e=>{
   const [min,max]=bounds(),step=e.shiftKey?60:16,current=measure();
   const height=e.key==='ArrowUp'?current+step:e.key==='ArrowDown'?current-step:e.key==='Home'?min:e.key==='End'?max:null;
   if(height===null)return;
   e.preventDefault();e.stopPropagation();setHeight(height);save();
  };
 }

 /** Opens the panel (starting the engine and reading the devices). */
 open(){
  if(!this.dialog.open)this.dialog.show();
  this.run(async()=>{await this.o.engine.start();await this.loadDevices();await this.loadModels();this.renderChain();this.startPolling();void this.refreshTakes();});
  if(!this.$('live-tuner').hidden)this.startTuner();
 }
 /** Closing the panel also stops listening back (and the score started with it). */
 close(){
  this.$<HTMLDetailsElement>('live-storage').open=false;
  this.$('live-storage-confirm').hidden=true;
  this.dialog.close();this.stopPolling();this.stopTuner();this.updatePill();
  if(!this.status)return;const withSong=this.songPlaying&&this.status.replay!==null;this.songPlaying=false;
  this.run(async()=>{await this.invoke('live_replay_stop');if(withSong)await this.o.song.pause();});
 }

 // The tuner: the latest input samples, a few times a second, while it is shown.
 private showTuner(on:boolean){const button=this.$('live-tuner-open');this.$('live-tuner').hidden=!on;button.setAttribute('aria-pressed',String(on));button.classList.toggle('primary',on);if(on)this.startTuner();else this.stopTuner();}
 private startTuner(){
  this.stopTuner();this.readings=[];
  this.tuner=window.setInterval(()=>{if(this.tunerBusy)return;this.tunerBusy=true;void this.invoke<{rate:number;samples:number[]}>('live_recent',{frames:4096}).then(r=>this.showPitch(r.samples,r.rate),()=>this.showPitch([],48000)).finally(()=>{this.tunerBusy=false;});},80);
 }
 private stopTuner(){window.clearInterval(this.tuner);this.tuner=0;}
 private showPitch(samples:number[],rate:number){
  const note=this.$('tuner-note'),octave=this.$('tuner-octave'),cents=this.$('tuner-cents'),hz=this.$('tuner-hz'),needle=this.$('tuner-needle'),panel=this.$('live-tuner');
  const pitch=samples.length?detectPitch(samples,rate):null;
  if(!pitch){this.readings=[];panel.classList.remove('in-tune');panel.classList.add('idle');if(!this.status?.enabled){note.textContent='–';octave.textContent='';cents.textContent='入力をオンにすると使えます';hz.textContent='';}return;}
  this.readings.push(pitch.hz);if(this.readings.length>5)this.readings.shift();
  const a4=Number(this.$<HTMLSelectElement>('tuner-a4').value)||440,n=noteOf(steady(this.readings),a4),off=Math.max(-50,Math.min(50,n.cents));
  note.textContent=n.name;octave.textContent=String(n.octave);cents.textContent=`${n.cents>=0?'+':''}${n.cents.toFixed(0)} セント`;hz.textContent=`${steady(this.readings).toFixed(1)} Hz`;
  needle.style.left=`${50+off}%`;panel.classList.remove('idle');panel.classList.toggle('in-tune',Math.abs(n.cents)<=3);
 }
 /** At startup: turn the input back on if it was on when the app closed. */
 restore(){if(store.get(ON_KEY)==='1')this.run(async()=>{await this.o.engine.start();await this.loadDevices();await this.setEnabled(true);});}
 /** The "liveRecording" setting changed. */
 setRecording(on:boolean){this.run(()=>this.invoke('live_recording',{on}));}

 private async loadDevices(){
  const r=await this.invoke<{devices:LiveDevice[];asio:boolean;config:LiveConfig}>('live_devices');this.devices=r.devices;this.asio=r.asio;this.config=r.config;
  if(!this.asio&&this.config.backend==='asio')this.config.backend='wasapi';
  this.renderDevice();
 }
 private async loadModels(){try{this.models=(await readNamLibrary()).models;}catch{this.models=[];}}
 private renderDevice(){
  const c=this.config;if(!c)return;const backend=this.$<HTMLSelectElement>('live-backend');backend.value=c.backend;backend.querySelector<HTMLOptionElement>('option[value=asio]')!.disabled=!this.asio;
  const mine=this.devices.filter(d=>d.backend===c.backend);
  const outputs=mine.filter(d=>d.outputs>0),inputs=mine.filter(d=>d.inputs>0);
  const opts=(list:LiveDevice[],current:string|null,def:string)=>`<option value="">${def}</option>`+list.map(d=>`<option value="${esc(d.name)}"${d.name===current?' selected':''}>${esc(d.name)}</option>`).join('');
  this.$('live-output').innerHTML=opts(outputs,c.output,c.backend==='asio'?'（最初のドライバ）':'既定の出力');
  this.$('live-input-device').innerHTML=opts(inputs,c.input,'既定の入力');
  this.$('live-input-row').hidden=c.backend==='asio';this.$('live-buffer-row').hidden=c.backend!=='asio';
  const device=c.backend==='asio'?outputs.find(d=>d.name===c.output)??outputs[0]:inputs.find(d=>d.name===c.input)??inputs.find(d=>d.defaultInput)??inputs[0];
  const channels=Math.max(1,device?.inputs??this.status?.inputChannels??2);
  this.$('live-channel').innerHTML=channelChoices(channels,c.channel,!!c.stereo).map(o=>`<option value="${o.value}"${o.selected?' selected':''}>${o.label}</option>`).join('');
  const sizes=bufferChoices(device,c.buffer);
  this.$<HTMLSelectElement>('live-link-mode').value=c.linkMode??'latency';
  this.$('live-buffer').innerHTML=sizes.map(({frames:n,usable})=>`<option value="${n}"${n===c.buffer?' selected':''}${usable?'':' disabled'}>${n}（${(n/48).toFixed(1)} ms）${usable?'':' ・このドライバでは使えません'}</option>`).join('');
  this.$<HTMLInputElement>('live-gain').value=String(c.inputDb);this.$('live-gain-out').textContent=`${c.inputDb>0?'+':''}${c.inputDb} dB`;
  this.$<HTMLInputElement>('live-monitor').checked=c.monitor;this.$<HTMLInputElement>('live-score').checked=!!c.recordScore;this.$<HTMLInputElement>('live-desktop').checked=!!c.recordDesktop;this.$<HTMLInputElement>('live-desktop-gain').value=String(c.desktopGain??1);this.$('live-desktop-gain-out').textContent=`${Math.round((c.desktopGain??1)*100)}%`;this.$<HTMLInputElement>('live-level').value=String(c.level);
  this.$('live-note').textContent=this.status?.deviceLost??this.status?.deviceNotice??this.defaultNote();
 }
 private defaultNote(){return this.config?.backend==='wasapi'?'WASAPI（共有）は遅延が大きめです（約40 ms）。練習にはASIOをおすすめします。':'';}
 /** Every few seconds while the panel is open: devices switched on or off appear and go
  *  (only the list; the choice stays). Not while a device menu is in use. */
 private async refreshDevices(){
  const r=await this.invoke<{devices:LiveDevice[]}>('live_devices');
  if(JSON.stringify(r.devices)===JSON.stringify(this.devices)||this.dialog.querySelector('.live-device')!.contains(document.activeElement))return;
  this.devices=r.devices;this.renderDevice();
 }
 private async flushLevels(){
  if(this.levelTimer){
   window.clearTimeout(this.levelTimer);this.levelTimer=0;
   const previous=this.levelSync;
   this.levelSync=(async()=>{await previous;await this.configure({});})();
  }
  const task=this.levelSync;if(task){await task;if(this.levelSync===task)this.levelSync=null;}
 }
 private async configure(next:Partial<LiveConfig>){
  if(!this.config)return;const before=this.config;this.config={...before,...next};
  try{await this.invoke('live_configure',{config:this.config});}catch(e){this.fail(e);}
  this.renderDevice();
 }
 private async setEnabled(on:boolean){
  if(this.busy)return;this.busy=true;const button=this.$<HTMLButtonElement>('live-toggle');button.disabled=true;
  try{
   if(on&&this.config)await this.invoke('live_configure',{config:this.config});
   this.status=await this.invoke<LiveStatus>('live_enable',{on,recording:this.o.recording()});
   store.set(ON_KEY,on?'1':null);
   this.updatePill();
   if(on&&!this.dialog.open)this.startBackground();
   if(on)await this.applyChain();
   this.$('live-note').textContent=this.status.fallback?`設定したデバイスを開けなかったため既定の出力を使っています：${this.status.fallback}`:'';
  }finally{this.busy=false;button.disabled=false;this.render();this.updatePill();}
 }

 // The monitor chain.
 private renderChain(){
  const c=this.chain,nam=this.$<HTMLSelectElement>('live-nam');
  nam.innerHTML='<option value="">なし</option>'+this.models.map(m=>`<option value="${esc(m.id)}"${m.id===c.nam?.model?' selected':''}>${esc(m.name)}</option>`).join('');
  if(c.nam&&!this.models.some(m=>m.id===c.nam!.model))nam.insertAdjacentHTML('beforeend',`<option value="${esc(c.nam.model)}" selected>${esc(c.nam.name)}</option>`);
  for(const [id,key] of [['live-bass','bass'],['live-mid','mid'],['live-treble','treble'],['live-out','output']] as const)this.$<HTMLInputElement>(id).value=String(c.tone[key]);
  this.$<HTMLInputElement>('live-cab').checked=c.tone.cabinet;
  this.$('live-plugin-list').innerHTML=c.plugins.map((p,i)=>`<li><span>${esc(p.name)}</span><button type="button" data-edit="${i}" title="プラグインの画面を開く">編集</button><button type="button" data-on="${i}" aria-pressed="${p.enabled}">${p.enabled?'オン':'オフ'}</button><button type="button" data-remove="${i}" aria-label="外す">×</button></li>`).join('')||'<li class="live-empty">なし</li>';
 }
 private saveChain(){store.set(CHAIN_KEY,JSON.stringify(this.chain));}
 private async namJson(id:string){const model=this.models.find(m=>m.id===id);return model?.json??await this.o.namModel(id);}
 private async sendNam(){
  const nam=this.chain.nam;
  if(!nam){this.norm=0;await this.o.host.send('live_nam',joinFrame({key:null},[]));return;}
  const json=await this.namJson(nam.model);this.norm=namOutputLevel({model:nam.model,kind:this.models.find(m=>m.id===nam.model)?.kind});
  await this.invoke('live_nam_tone',engineTone(this.chain.tone,this.norm));
  await this.o.host.send('live_nam',joinFrame({key:nam.model},[new TextEncoder().encode(json)]));
 }
 private sendTone(){return this.invoke('live_nam_tone',engineTone(this.chain.tone,this.norm));}
 private async loadPlugin(index:number){
  const p=this.chain.plugins[index];if(this.ids.has(index)||!this.o.fx)return;
  const loaded=await this.o.fx.load(p.path,p.state);this.ids.set(index,loaded.id);
 }
 private async sendFx(){
  if(!this.o.fx){await this.invoke('live_fx',{fx:[]});return;}
  for(let i=0;i<this.chain.plugins.length;i++)await this.loadPlugin(i);
  const fx=this.chain.plugins.map((p,i)=>({kind:'external',id:this.ids.get(i)!,enabled:p.enabled,amount:0}));
  await this.invoke('live_fx',{fx});
 }
 private async applyChain(){await this.sendNam();await this.sendFx();}
 private async removePlugin(index:number){
  const id=this.ids.get(index);this.chain.plugins.splice(index,1);
  const ids=[...this.ids.entries()].filter(([i])=>i!==index).map(([i,v])=>[i>index?i-1:i,v] as [number,string]);this.ids=new Map(ids);
  this.saveChain();this.renderChain();await this.sendFx();if(id&&this.o.fx)await this.o.fx.close(id);
 }

 // Polling and drawing.
 private startPolling(){
  this.stopPolling();window.clearInterval(this.background);this.background=0;
  this.timers.push(window.setInterval(()=>this.run(async()=>{this.status=await this.invoke<LiveStatus>('live_status');this.render();}),70));
  this.timers.push(window.setInterval(()=>this.run(()=>this.refreshOverview()),1000));
  this.timers.push(window.setInterval(()=>this.run(()=>this.refreshDevices()),3000));
  this.run(()=>this.refreshOverview());
 }
 private stopPolling(){for(const t of this.timers)window.clearInterval(t);this.timers=[];if(this.status?.enabled)this.startBackground();}
 /** While the panel is closed: a slow poll for the recording indicator. */
 private startBackground(){if(this.background||this.dialog.open)return;this.background=window.setInterval(()=>this.run(async()=>{this.status=await this.invoke<LiveStatus>('live_status');this.updatePill();}),1000);}
 private async refreshOverview(){
  const s=this.status;if(!s)return;const rate=s.sampleRate||48000,view=viewRange(s.timeline.end,rate);
  const canvas=this.$<HTMLCanvasElement>('live-canvas');const width=Math.max(100,canvas.clientWidth);
  const from=Math.max(0,view[0]),to=Math.max(from+1,view[1]),buckets=Math.max(1,Math.round(width*(to-from)/(view[1]-view[0])));
  this.overview=await this.invoke<LiveOverview>('live_overview',{from,to,buckets});this.drawn=[from,to];this.draw();
 }
 private updatePill(){
  const s=this.status,on=!!s?.enabled;this.pill.hidden=!on||this.dialog.open;
  // Always-on recording is "Rewind" (the last five minutes to go back to), shown without alarm red.
  this.pill.textContent=s?recordingLabel(s):'楽器入力';this.pill.classList.toggle('recording',!!s?.recording);
  this.stopDesktop.hidden=this.pill.hidden||!(s?.desktopRequested||s?.desktopActive);
 }
 private render(){
  const s=this.status;if(!s)return;const on=s.enabled;
  const toggle=this.$<HTMLButtonElement>('live-toggle');toggle.textContent=on?'入力をオフ':'入力をオン';toggle.classList.toggle('primary',!on);
  const rec=this.$('live-rec');rec.textContent=!on?'入力オフ':s.recording?recordingLabel(s):'Rewindオフ（設定→楽器入力）';rec.className='live-rec'+(on&&s.recording?' on':'');
  const inMeter=this.$<HTMLMeterElement>('live-in-meter');inMeter.value=meterFill(s.inputPeak);inMeter.classList.toggle('clip',s.inputPeak>=0.98);
  const db=peakDb(s.inputPeak);this.$('live-in-db').textContent=db<=-60?'-∞':`${db.toFixed(0)} dB`;
  this.$<HTMLMeterElement>('live-out-meter').value=meterFill(s.monitorPeak);
  // The chosen device went away or came back: say so, and list what is there now.
  // Why the chosen device is not playing, else a passing remark (e.g. the ASIO driver was taken back).
  const message=s.deviceLost??s.deviceNotice??null;
  if(message!==this.lost){this.lost=message;this.$('live-note').textContent=this.lost??this.defaultNote();this.run(()=>this.refreshDevices());}
  this.$('live-reconnect').hidden=!s.deviceTaken;
  // Only problems are shown here (recording errors, desktop audio).
  this.$('live-latency').textContent=on?[s.error?`録音エラー：${s.error}`:'',s.desktopError??''].filter(Boolean).join(' ・ '):'';
  this.$<HTMLButtonElement>('live-take').textContent=s.take!==null?'保存を終了':'保存を開始';
  this.$<HTMLButtonElement>('live-take').classList.toggle('primary',s.take!==null);
  if(this.overview)this.draw();
  this.updatePill();
 }
 private draw(){
  const s=this.status,o=this.overview;const canvas=this.$<HTMLCanvasElement>('live-canvas');if(!s||!o)return;
  const dpr=window.devicePixelRatio||1,w=canvas.clientWidth,h=canvas.clientHeight||120;canvas.width=Math.round(w*dpr);canvas.height=Math.round(h*dpr);
  const g=canvas.getContext('2d');if(!g)return;g.setTransform(dpr,0,0,dpr,0,0);
  const css=getComputedStyle(this.dialog),color=(n:string,d:string)=>css.getPropertyValue(n).trim()||d;
  const accent=color('--accent','#79dfc0'),muted=color('--muted','#9cb4c4'),line=color('--line','#344553');
  const rate=s.sampleRate||48000,view=viewRange(s.timeline.end,rate);g.clearRect(0,0,w,h);
  // Phrases, then where the score was playing (top strip).
  g.fillStyle=accent+'22';for(const [a,b] of o.phrases){const x=xAt(a,w,view);g.fillRect(x,0,xAt(b,w,view)-x,h);}
  g.fillStyle=accent;for(let i=0;i<o.marks.length;i++){const m=o.marks[i];if(m[2]===null)continue;const x=xAt(m[0],w,view),x2=i+1<o.marks.length?xAt(o.marks[i+1][0],w,view):x+2;g.fillRect(x,0,Math.max(1,x2-x),3);}
  // What is recorded: from the oldest frame kept.
  const oldestX=xAt(s.timeline.oldest,w,view);if(oldestX>0){g.fillStyle=line+'55';g.fillRect(0,0,oldestX,h);}
  const mid=h/2+4,amp=(h-12)/2,n=o.dry.length,[from,to]=this.drawn,step=(to-from)/Math.max(1,n);
  for(let i=0;i<n;i++){const x=xAt(from+i*step,w,view),bw=Math.max(1,xAt(from+(i+1)*step,w,view)-x);const d=Math.min(1,o.dry[i]*2),wv=Math.min(1,(o.wet[i]??0)*2);
   g.fillStyle=muted+'99';g.fillRect(x,mid-d*amp,bw,d*amp*2);
   if(wv>0){g.fillStyle=accent+'aa';g.fillRect(x,mid-wv*amp*0.8,bw,wv*amp*1.6);}}
  // Minute ticks.
  g.fillStyle=muted;g.font='10px system-ui';for(let sec=0;sec<=HISTORY_SECONDS;sec+=60){const x=xAt(view[1]-sec*rate,w,view);g.fillRect(x,h-4,1,4);g.fillText(agoLabel(sec),Math.min(w-22,Math.max(0,x-10)),h-6);}
  if(this.selected){const [a,b]=this.selected;const x=xAt(a,w,view);g.fillStyle=accent+'33';g.fillRect(x,0,xAt(b,w,view)-x,h);g.strokeStyle=accent;g.strokeRect(x+0.5,0.5,xAt(b,w,view)-x-1,h-1);}
  if(s.take!==null){const x=xAt(s.take,w,view);g.fillStyle='#ef746b';g.fillRect(x,0,2,h);}
  if(s.replay!==null){const x=xAt(s.replay,w,view);g.fillStyle=color('--text','#fff');g.fillRect(x,0,2,h);}
  const sel=this.selected;this.$('live-sel').textContent=sel?`選択 ${agoLabel((s.timeline.end-sel[0])/rate)} 〜 ${agoLabel((s.timeline.end-sel[1])/rate)}（${durationLabel((sel[1]-sel[0])/rate)}）${songAt(o.marks,sel[0],rate)!==null?' ・ 譜面再生中に録音':''}`:'';
 }

 // Listening back and saving.
 private range():[number,number]|null{
  const s=this.status;if(!s)return null;if(this.selected)return this.selected;
  const last=this.overview?.phrases.at(-1);if(last)return [last[0],last[1]];
  return selection(s.timeline.end-30*(s.sampleRate||48000),s.timeline.end,s.timeline.oldest,s.timeline.end);
 }
 private async play(from?:number){
  const s=this.status;if(!s)return;await this.flushLevels();const r=from!==undefined?[from,s.timeline.end] as [number,number]:this.range();if(!r)return;
  const withSong=this.$<HTMLInputElement>('live-song').checked;
  // A replay with the score waits for it to start fresh: stop it first.
  if(withSong)await this.o.song.pause();
  const result=await this.invoke<{song:number|null;tick:number|null}>('live_replay',{from:r[0],to:r[1],looping:this.$<HTMLInputElement>('live-loop').checked&&from===undefined,source:this.$<HTMLSelectElement>('live-source').value,withSong});
  // The replay waits in the engine for the score to start, then both begin together.
  if(result.tick!==null){this.songPlaying=true;this.o.song.play(result.tick);}
  else if(withSong)this.o.message('この範囲は譜面の再生中に録音されていないため、録音だけ再生します。');
 }
 private extra(){return {amp:this.chain.nam?.name??null,plugins:this.chain.plugins.filter(p=>p.enabled).map(p=>p.name)};}
 private async refreshTakes(){
  let takes:{name:string;path:string;seconds?:number;amp?:string|null}[]=[];try{takes=await this.invoke('live_takes');}catch{return;}
  this.$('live-take-list').innerHTML=takes.length?takes.slice(0,30).map(t=>`<li><span>${esc(takeTitle(t.name))}</span><small>${t.seconds?durationLabel(t.seconds):''}${t.amp?` ・ ${esc(String(t.amp))}`:''}</small><button type="button" data-reveal="${esc(t.path)}">フォルダで表示</button></li>`).join(''):'<li class="live-empty">まだありません</li>';
 }

 private wire(){
  const d=this.dialog,$=<T extends HTMLElement>(id:string)=>this.$<T>(id);
  $('live-close').onclick=()=>this.close();d.addEventListener('cancel',e=>{e.preventDefault();this.close();});
  // A click anywhere outside the panel (and its pill) closes it; the input keeps running.
  document.addEventListener('pointerdown',e=>{const target=e.target as Node|null;if(this.dialog.open&&target&&!this.dialog.contains(target)&&!this.pill.contains(target))this.close();},true);
  $('live-toggle').onclick=()=>this.run(()=>this.setEnabled(!this.status?.enabled));
  $<HTMLSelectElement>('live-backend').onchange=e=>this.run(()=>this.configure({backend:(e.target as HTMLSelectElement).value as LiveConfig['backend'],output:null}));
  $<HTMLSelectElement>('live-output').onchange=e=>this.run(()=>this.configure({output:(e.target as HTMLSelectElement).value||null}));
  $<HTMLSelectElement>('live-input-device').onchange=e=>this.run(()=>this.configure({input:(e.target as HTMLSelectElement).value||null}));
  // Switching mono/stereo reopens the input and starts the last five minutes over.
  $<HTMLSelectElement>('live-channel').onchange=e=>this.run(()=>this.configure(readChannel((e.target as HTMLSelectElement).value)));
  $<HTMLSelectElement>('live-buffer').onchange=e=>this.run(()=>this.configure({buffer:Number((e.target as HTMLSelectElement).value)}));
  $<HTMLSelectElement>('live-link-mode').onchange=e=>this.run(()=>this.configure({linkMode:(e.target as HTMLSelectElement).value as LiveConfig['linkMode']}));
  const levels=()=>{window.clearTimeout(this.levelTimer);this.levelTimer=window.setTimeout(()=>this.run(()=>this.flushLevels()),120);};
  $<HTMLInputElement>('live-gain').oninput=e=>{const v=Number((e.target as HTMLInputElement).value);if(this.config)this.config.inputDb=v;$('live-gain-out').textContent=`${v>0?'+':''}${v} dB`;levels();};
  $<HTMLInputElement>('live-level').oninput=e=>{if(this.config)this.config.level=Number((e.target as HTMLInputElement).value);levels();};
  $<HTMLInputElement>('live-score').onchange=e=>this.run(()=>this.configure({recordScore:(e.target as HTMLInputElement).checked}));
  $<HTMLInputElement>('live-desktop-gain').oninput=e=>{const v=Number((e.target as HTMLInputElement).value);if(this.config)this.config.desktopGain=v;$('live-desktop-gain-out').textContent=`${Math.round(v*100)}%`;levels();};
  $<HTMLInputElement>('live-desktop').onchange=e=>this.run(()=>this.configure({recordDesktop:(e.target as HTMLInputElement).checked}));
  $<HTMLInputElement>('live-monitor').onchange=e=>{if(this.config)this.config.monitor=(e.target as HTMLInputElement).checked;levels();};
  $<HTMLSelectElement>('live-nam').onchange=e=>{const id=(e.target as HTMLSelectElement).value;const model=this.models.find(m=>m.id===id);this.chain.nam=id?{model:id,name:model?.name??id}:null;if(!id)this.chain.tone={...defaultTone(),cabinet:this.chain.tone.cabinet};this.saveChain();this.run(()=>this.sendNam());};
  let toneTimer=0;const tone=()=>{this.saveChain();window.clearTimeout(toneTimer);toneTimer=window.setTimeout(()=>this.run(()=>this.sendTone()),60);};
  for(const [id,key] of [['live-bass','bass'],['live-mid','mid'],['live-treble','treble'],['live-out','output']] as const)$<HTMLInputElement>(id).oninput=e=>{this.chain.tone[key]=Number((e.target as HTMLInputElement).value);tone();};
  $<HTMLInputElement>('live-cab').onchange=e=>{this.chain.tone.cabinet=(e.target as HTMLInputElement).checked;tone();};
  const add=$<HTMLSelectElement>('live-plugin-add');
  add.onfocus=()=>{if(this.plugins.length||!this.o.fx)return;this.run(async()=>{this.plugins=(await this.o.fx!.scan()).filter(p=>/vst3/i.test(p.format));add.innerHTML='<option value="">＋ VST3 を追加…</option>'+this.plugins.map(p=>`<option value="${esc(p.path)}">${esc(p.name)}</option>`).join('');});};
  add.onchange=()=>{const plugin=this.plugins.find(p=>p.path===add.value);add.value='';if(!plugin||this.chain.plugins.length>=8)return;this.chain.plugins.push({path:plugin.path,name:plugin.name,enabled:true});this.saveChain();this.renderChain();this.run(()=>this.sendFx());};
  $('live-plugin-list').onclick=e=>{
   const b=(e.target as HTMLElement).closest('button');if(!b)return;
   if(b.dataset.remove)this.run(()=>this.removePlugin(Number(b.dataset.remove)));
   if(b.dataset.on){const p=this.chain.plugins[Number(b.dataset.on)];p.enabled=!p.enabled;this.saveChain();this.renderChain();this.run(()=>this.sendFx());}
   if(b.dataset.edit){const i=Number(b.dataset.edit);this.run(async()=>{await this.loadPlugin(i);const id=this.ids.get(i);if(!id||!this.o.fx)return;const r=await this.o.fx.editor(id);if(this.chain.plugins[i]){this.chain.plugins[i].state=r.state;this.saveChain();}});}
  };
  // Timeline: drag selects, click plays from there, double click selects a phrase.
  const canvas=$<HTMLCanvasElement>('live-canvas');
  const frame=(e:PointerEvent|MouseEvent)=>{const s=this.status;if(!s)return 0;const r=canvas.getBoundingClientRect();return frameAt(e.clientX-r.left,r.width,viewRange(s.timeline.end,s.sampleRate||48000));};
  canvas.onpointerdown=e=>{canvas.setPointerCapture(e.pointerId);this.drag={from:frame(e),x:e.clientX};};
  canvas.onpointermove=e=>{if(!this.drag||!this.status||Math.abs(e.clientX-this.drag.x)<3)return;this.selected=selection(this.drag.from,frame(e),this.status.timeline.oldest,this.status.timeline.end);this.draw();};
  canvas.onpointerup=e=>{const drag=this.drag;this.drag=null;if(!drag||!this.status)return;if(Math.abs(e.clientX-drag.x)<3){if(e.detail<2)this.run(()=>this.play(Math.max(drag.from,this.status!.timeline.oldest)));}else this.draw();};
  canvas.ondblclick=e=>{const p=this.overview&&phraseAt(this.overview.phrases,frame(e));if(p){this.selected=[p[0],p[1]];this.run(()=>this.invoke('live_replay_stop'));this.draw();}};
  $('live-tuner-open').onclick=()=>this.showTuner($('live-tuner').hidden);
  const a4=$<HTMLSelectElement>('tuner-a4');a4.value=store.get(A4_KEY)??'440';if(!a4.value)a4.value='440';a4.onchange=()=>{store.set(A4_KEY,a4.value);this.readings=[];};
  $('live-play').onclick=()=>this.run(()=>this.play());
  $('live-stop').onclick=()=>this.run(async()=>{await this.invoke('live_replay_stop');if(this.songPlaying){this.songPlaying=false;await this.o.song.pause();}});
  $('live-save').onclick=()=>this.run(async()=>{const r=this.range();if(!r)return;await this.flushLevels();const saved=await this.invoke<{path:string}>('live_save',{from:r[0],to:r[1],extra:this.extra()});this.o.message(`保存しました：${saved.path}`);await this.refreshTakes();});
  $('live-take').onclick=()=>this.run(async()=>{
   if(this.status?.take!==null&&this.status?.take!==undefined){
    try{
     const r=await this.invoke<{path:string;seconds:number}|null>('live_take_stop');
     if(r)this.o.message(`保存しました（${durationLabel(r.seconds)}）：${r.path}`);
     else this.o.message('停止するテイクがありません。');
    }finally{
     // A partial save can leave a usable DI file even when stopping reports an error.
     await this.refreshTakes();
    }
    return;
   }
   await this.invoke('live_take_start',{back:Number($<HTMLSelectElement>('live-back').value),extra:this.extra()});
  });
  // Two presses: the first explains (cable, volume), the second measures.
  let armed=0;
  $('live-ping').onclick=()=>this.run(async()=>{
   const out=$('live-ping-out'),button=$('live-ping');
   if(!armed){out.textContent='出力→入力をケーブルでつなぎ（ギターは外す）、音量を小さめにしてから、もう一度押してください。クリック音が5回鳴ります。';button.textContent='測る';armed=window.setTimeout(()=>{armed=0;button.textContent='遅延を実測…';if(out.textContent?.startsWith('出力→入力'))out.textContent='';},10000);return;}
   window.clearTimeout(armed);armed=0;button.textContent='遅延を実測…';out.textContent='測定中…';
   try{const r=await this.invoke<{ms:number;reportedMs:number;spreadMs:number}>('live_ping');out.textContent=`機器の往復 ${r.ms.toFixed(1)} ms（ドライバ申告 ${r.reportedMs.toFixed(1)} ms、ばらつき ${r.spreadMs.toFixed(1)} ms）。遅延表示に反映しました。`;}catch(e){out.textContent='';throw e;}
  });
  $('live-reconnect').onclick=()=>this.run(async()=>{await this.invoke('live_reconnect');this.$('live-reconnect').hidden=true;});
  $('live-folder').onclick=()=>this.run(()=>this.invoke('live_reveal',{path:null}));
  const storage=$<HTMLDetailsElement>('live-storage'),confirmClear=$('live-storage-confirm');
  const updateStorage=(clearClosed=false)=>this.run(async()=>{
   const size=$('live-storage-size');
   confirmClear.hidden=true;
   const buttons=storage.querySelectorAll('button');
   if(buttons[0].disabled)return;
   buttons.forEach(button=>button.disabled=true);
   size.textContent=clearClosed?'削除中…':'集計中…';
   try{
    const bytes=await this.invoke<number>('live_rewind_storage',{clearClosed});
    const cap=this.config? ` / 上限 ${Math.max(100,this.config.diskMb)} MiB`:'';
    size.textContent=`使用量 ${(bytes/1048576).toFixed(1)} MiB${cap}`;
   }catch(e){size.textContent=`処理できませんでした：${String(e)}`;}
   finally{buttons.forEach(button=>button.disabled=false);}
  });
  storage.ontoggle=()=>{confirmClear.hidden=true;if(storage.open)updateStorage();};
  $('live-storage-refresh').onclick=()=>updateStorage();
  $('live-storage-clear').onclick=()=>{confirmClear.hidden=false;$('live-storage-cancel').focus();};
  $('live-storage-cancel').onclick=()=>{confirmClear.hidden=true;};
  $('live-storage-delete').onclick=()=>{if(storage.open&&!confirmClear.hidden)updateStorage(true);};
  $('live-take-list').onclick=e=>{const b=(e.target as HTMLElement).closest<HTMLButtonElement>('button[data-reveal]');if(b)this.run(()=>this.invoke('live_reveal',{path:b.dataset.reveal}));};
  window.addEventListener('resize',()=>{if(this.dialog.open)this.draw();});
 }
}
