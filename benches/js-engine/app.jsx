// A React tree of 1,000 rows on Glyx's own reconciler version, with a host that only records what it is told (no window, no renderer), so
// what is timed is the JS engine. Bundled and run by `examples/js_bench.rs` in glyx-runtime; see README.md.
globalThis.setTimeout ??= () => 0;
globalThis.clearTimeout ??= () => {};
globalThis.console ??= { log() {}, warn() {}, error() {} };
import React,{useState,memo} from 'react';
import Reconciler from 'react-reconciler';
let nid=1,cmds=0;const N={};
const host={supportsMutation:true,supportsPersistence:false,isPrimaryRenderer:true,noTimeout:-1,
getRootHostContext:()=>N,getChildHostContext:()=>N,prepareForCommit:()=>null,resetAfterCommit(){},preparePortalMount(){},
shouldSetTextContent:()=>false,createInstance:(t,p)=>{cmds++;const{children,...r}=p;return{id:nid++,t,props:JSON.stringify(r),c:[]}},
createTextInstance:t=>{cmds++;return{id:nid++,text:t}},appendInitialChild:(p,c)=>p.c.push(c),finalizeInitialChildren:()=>false,
prepareUpdate:(i,t,o,n)=>{for(const k in n)if(k!=='children'&&n[k]!==o[k])return true;return null},
commitUpdate:(i,u,t,o,n)=>{cmds++;const{children,...r}=n;i.props=JSON.stringify(r)},commitTextUpdate:(i,o,n)=>{cmds++;i.text=n},
appendChild:(p,c)=>p.c.push(c),appendChildToContainer:(p,c)=>{p.c=[c]},insertBefore(){},insertInContainerBefore(){},removeChild(){},removeChildFromContainer(){},clearContainer(){},
scheduleTimeout:()=>0,cancelTimeout(){},getCurrentEventPriority:()=>16,getInstanceFromNode:()=>null,beforeActiveInstanceBlur(){},afterActiveInstanceBlur(){},prepareScopeUpdate(){},getInstanceFromScope:()=>null,detachDeletedInstance(){},getPublicInstance:i=>i};
const R=Reconciler(host);const root=R.createContainer({c:[]},0,null,false,null,'',()=>{},null);
const Row=({i,sel,tick})=><view style={{flexDirection:'row',padding:8,gap:4,backgroundColor:sel?'#335':'#223'}} onPress={()=>i}>
 <view style={{width:24,height:24,borderRadius:12}}/><text style={{fontSize:14,color:'#fff'}}>{'Row '+i}</text><text style={{fontSize:12,opacity:.7}}>{String(i*tick)}</text></view>;
let set;const App=()=>{const[t,s]=useState(1);set=s;const o=[];for(let i=0;i<ROWS;i++)o.push(<Row key={i} i={i} sel={i===t%ROWS} tick={t}/>);return <view>{o}</view>};
globalThis.ROWS=1000;
globalThis.mount=()=>{R.flushSync(()=>R.updateContainer(<App/>,root,null,()=>{}));return cmds};
let t=1;globalThis.update=()=>{t++;R.flushSync(()=>set(t));return cmds};
