/** Pure helpers for the instrument input panel (src/live-input.ts): timeline geometry,
 * labels and the saved chain. The engine side is src-tauri/src/live_input.rs. */
export type LiveConfig={backend:'wasapi'|'asio';output:string|null;input:string|null;channel:number;stereo?:boolean;buffer:number;inputDb:number;level:number;monitor:boolean;diskMb:number;recordWet:boolean;recordScore?:boolean;recordDesktop?:boolean;desktopGain?:number;linkMode?:'latency'|'stable'};
export type LiveDevice={backend:'wasapi'|'asio';name:string;inputs:number;outputs:number;sampleRate:number;bufferMin:number;bufferMax:number;bufferSizes?:number[];defaultInput:boolean;defaultOutput:boolean};
export type LiveStatus={
 desktopActive?:boolean;desktopRetrying?:boolean;desktopRequested?:boolean;scoreRequested?:boolean;
 enabled:boolean;recording:boolean;backend:string|null;output:string|null;input:string|null;inputChannels:number;buffer:number;fallback:string|null;sampleRate:number;
 inputPeak:number;monitorPeak:number;
 latency:{totalMs:number;driverInMs:number;driverOutMs:number;heldMs:number;pluginsMs:number;hiddenMs?:number;measured?:boolean};
 drops:{overflows:number;underruns:number;trimmed:number;recorder:number;fxLate:number;musicShort?:number;overloads:number};
 inputCallbacks:number;timeline:{oldest:number;end:number};take:number|null;replay:number|null;error:string|null;desktopError?:string|null;deviceLost:string|null;deviceTaken?:boolean;deviceNotice?:string|null;xruns:number;
};
export type LiveOverview={dry:number[];wet:number[];phrases:[number,number][];marks:[number,number,number|null][];rate?:number};

export function recordingLabel(s:Pick<LiveStatus,'recording'|'take'|'desktopActive'|'desktopRequested'|'desktopRetrying'|'desktopError'|'scoreRequested'>){
 const sources=['楽器',s.scoreRequested?'譜面':'',s.desktopActive?'他アプリ音':''].filter(Boolean);
 const label=s.recording?`⟲ Rewind：${sources.join('＋')}${s.take!==null?' ・ テイク保存中':''}`:'楽器入力';
 if(s.desktopError)return label+(s.desktopRetrying?' ・ 他アプリ音取得失敗（再接続待ち）':' ・ 他アプリ音取得失敗');
 if(!s.recording&&s.desktopActive)return label+' ・ 他アプリ音取得中';
 return s.desktopRequested&&!s.desktopActive?label+' ・ 他アプリ音待機':label;
}
export type LiveTone={input:number;output:number;bass:number;mid:number;treble:number;cabinet:boolean};
export type LivePlugin={path:string;name:string;enabled:boolean;state?:string};
export type LiveChain={nam:{model:string;name:string}|null;tone:LiveTone;plugins:LivePlugin[]};
export const HISTORY_SECONDS=300;
export const defaultTone=():LiveTone=>({input:0,output:-6,bass:0,mid:0,treble:0,cabinet:true});
export const defaultChain=():LiveChain=>({nam:null,tone:defaultTone(),plugins:[]});

/** The saved chain, repaired: unknown fields dropped, numbers clamped. */
export function readChain(raw:string|null):LiveChain{
 const chain=defaultChain();
 try{
  const saved=JSON.parse(raw||'null');if(!saved||typeof saved!=='object')return chain;
  if(saved.nam&&typeof saved.nam.model==='string')chain.nam={model:saved.nam.model,name:String(saved.nam.name??saved.nam.model)};
  const t=saved.tone??{};const num=(v:unknown,lo:number,hi:number,d:number)=>typeof v==='number'&&Number.isFinite(v)?Math.min(hi,Math.max(lo,v)):d;
  chain.tone={input:num(t.input,-24,24,0),output:num(t.output,-40,12,-6),bass:num(t.bass,-12,12,0),mid:num(t.mid,-12,12,0),treble:num(t.treble,-12,12,0),cabinet:t.cabinet!==false};
  if(Array.isArray(saved.plugins))chain.plugins=saved.plugins.filter((p:LivePlugin)=>p&&typeof p.path==='string').slice(0,8).map((p:LivePlugin)=>({path:p.path,name:String(p.name??p.path),enabled:p.enabled!==false,...(typeof p.state==='string'?{state:p.state}:{})}));
 }catch{}
 return chain;
}

/** dBFS of a peak (floor -60). */
export const peakDb=(peak:number)=>peak>0?Math.max(-60,20*Math.log10(peak)):-60;
/** Meter fill 0..1 for -60..0 dBFS. */
export const meterFill=(peak:number)=>(peakDb(peak)+60)/60;

/** "-1:05" style label for seconds before now. */
export function agoLabel(seconds:number){
 const s=Math.max(0,Math.round(seconds));if(s===0)return '今';
 return `-${Math.floor(s/60)}:${String(s%60).padStart(2,'0')}`;
}
/** "1:05.3" for a duration. */
export function durationLabel(seconds:number){
 const s=Math.max(0,seconds);return `${Math.floor(s/60)}:${(s%60).toFixed(1).padStart(4,'0')}`;
}

/** The visible window: the last HISTORY_SECONDS ending now (the start is negative while
 * less than that has been recorded). */
export function viewRange(end:number,rate:number):[number,number]{return [end-HISTORY_SECONDS*rate,end];}
/** x (0..width) <-> frame within the view. */
export const frameAt=(x:number,width:number,view:[number,number])=>Math.round(view[0]+(Math.min(width,Math.max(0,x))/Math.max(1,width))*(view[1]-view[0]));
export const xAt=(frame:number,width:number,view:[number,number])=>(frame-view[0])/Math.max(1,view[1]-view[0])*width;

/** A selection made by dragging from a to b, kept inside what is recorded; null when empty. */
export function selection(a:number,b:number,oldest:number,end:number):[number,number]|null{
 const from=Math.max(oldest,Math.min(a,b)),to=Math.min(end,Math.max(a,b));return to-from>0?[from,to]:null;
}

/** The phrase under a frame (double click selects it). */
export const phraseAt=(phrases:[number,number][],frame:number)=>phrases.find(([s,e])=>frame>=s&&frame<e)??null;

/** Where the song was at a frame, from the marks (frame, unixMs, song seconds or null). */
export function songAt(marks:[number,number,number|null][],frame:number,rate:number):number|null{
 let best:[number,number,number|null]|undefined;for(const m of marks){if(m[0]<=frame)best=m;else break;}
 return best&&best[2]!==null?best[2]+(frame-best[0])/rate:null;
}

/** The input channel menu: each channel alone, then the pairs (1+2, 3+4…) recorded as
 * stereo. A pair's value is its first channel plus "s"; a saved stereo channel selects the
 * pair it starts, or for an odd one the pair it ends (channel 4 → "3+4"). */
export function channelChoices(channels:number,channel:number,stereo:boolean):{value:string;label:string;selected:boolean}[]{
 const n=Math.max(1,channels),out=[];
 for(let i=0;i<n;i++)out.push({value:String(i),label:String(i+1),selected:!stereo&&i===channel});
 const pair=Math.min(channel-channel%2,Math.max(0,n-2));
 for(let i=0;i+1<n;i+=2)out.push({value:`${i}s`,label:`${i+1}+${i+2}（ステレオ）`,selected:stereo&&i===pair});
 return out;
}
/** A channel menu value as config: {channel, stereo}. */
export function readChannel(value:string):{channel:number;stereo:boolean}{return {channel:Number.parseInt(value,10)||0,stereo:value.endsWith('s')};}

/** "合計 8.1 ms（入力 2.8 + 出力 4.5 + 待ち 0.7 + プラグイン 0.0）" */
/** The ASIO buffers to offer: what the driver says it accepts (its granularity; Nano Cortex
 * takes powers of two only), else the usual sizes within its range. A saved buffer it does not
 * accept stays listed, marked unusable, so the panel shows what is set. */
export function bufferChoices(device:LiveDevice|undefined,current:number):{frames:number;usable:boolean}[]{
 const known=device?.bufferSizes?.length?device.bufferSizes:null;
 const lo=Math.max(16,device?.bufferMin??32),hi=Math.min(2048,device?.bufferMax??1024);
 const sizes=known?known.filter(n=>n<=2048):[32,48,64,96,128,192,256,384,512,1024].filter(n=>n>=lo&&n<=hi);
 const out=sizes.map(frames=>({frames,usable:true}));
 if(!sizes.includes(current))out.push({frames:current,usable:!known});
 return out.sort((a,b)=>a.frames-b.frames);
}

/** The monitor's round trip: measured (the interface's own round trip from the loopback
 * measurement, scaled with the buffer) or, until measured, what the driver reports (often
 * well short: Nano Cortex leaves out 12.8 ms). */
export function latencyLabel(l:LiveStatus['latency']){
 const f=(v:number)=>v.toFixed(1),plugins=l.pluginsMs>0?` + プラグイン ${f(l.pluginsMs)}`:'',held=l.heldMs>0.05?` + 待ち ${f(l.heldMs)}`:'';
 if(l.measured)return `合計 ${f(l.totalMs)} ms（実測：機器の往復 ${f(l.driverInMs+l.driverOutMs+(l.hiddenMs??0))}${held}${plugins}）`;
 return `合計 ${f(l.totalMs)} ms以上（ドライバ申告：入力 ${f(l.driverInMs)} + 出力 ${f(l.driverOutMs)}${held}${plugins}・未実測）`;
}

/** Drops worth showing, as one line ('' when everything kept up). */
export function dropsLabel(d:LiveStatus['drops'],rate:number){
 const parts:string[]=[];const ms=(frames:number)=>`${(frames/rate*1000).toFixed(0)} ms`;
 if(d.overflows)parts.push(`入力のあふれ ${ms(d.overflows)}`);if(d.underruns)parts.push(`入力の不足 ${ms(d.underruns)}`);
 if(d.recorder)parts.push(`録音の取りこぼし ${ms(d.recorder)}`);if(d.fxLate)parts.push(`プラグインの遅れ ${ms(d.fxLate)}`);if(d.musicShort)parts.push(`譜面の音の欠け ${ms(d.musicShort)}`);if(d.overloads)parts.push(`処理落ち ${d.overloads} 回`);
 return parts.join(' · ');
}

/** The NAM knobs the engine gets: the panel's tone plus the model's loudness leveling. */
export const engineTone=(tone:LiveTone,norm:number):LiveTone=>({...tone,output:tone.output+norm});

/** A take's name ("2026-11-27 03.07.20", when it was saved) as a time to read. */
export function takeTitle(name:string){return name.replace(/^(\d{4})-(\d\d)-(\d\d) (\d\d)\.(\d\d)\.(\d\d)/,'$1/$2/$3 $4:$5:$6');}
