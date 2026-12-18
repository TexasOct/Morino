// Identity-aware cleanup for this fixed macOS offline fixture, not an OS sandbox.
import { spawnSync } from "node:child_process";
import { createHmac, randomUUID, createHash } from "node:crypto";
import { readFileSync, writeFileSync, readdirSync, realpathSync, appendFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
const digest = text=>createHash("sha256").update(text).digest("hex");
const heldChildren=new Map();
export function holdChild(child,identity) {
  if(child.pid!==identity.pid) throw new Error("held child identity mismatch");
  heldChildren.set(child.pid,{child,identity});
}
export function probe(pid, deadline, observe=()=>{}) {
  if (Date.now()>=deadline) throw new Error("identity probe deadline");
  const result=spawnSync("/bin/ps",["-ww","-p",String(pid),"-o","ppid=","-o","uid=","-o","stat=","-o","lstart=","-o","command="],
    {encoding:"utf8",timeout:Math.max(1,Math.min(500,deadline-Date.now()))});
  if (result.status===1 && !result.stdout?.trim()) {observe({pid,state:"absent"});return null;}
  if (result.error || result.status!==0) throw new Error("OS identity probe failed");
  const match=result.stdout.trim().match(/^(\d+)\s+(\d+)\s+(\S+)\s+(.{24})\s+(.+)$/);
  if(!match) throw new Error("OS identity probe incomplete");
  const psIdentity={pid,ppid:Number(match[1]),uid:Number(match[2]),birth:match[4],stat:match[3],commandHash:digest(match[5])};
  if(match[3].startsWith("Z")) {observe({...psIdentity,state:"exited-unreaped"});return null;}
  const mapped=spawnSync("/usr/sbin/lsof",["-nP","-a","-p",String(pid),"-d","txt,cwd","-Ffn"],{encoding:"utf8",timeout:Math.max(1,Math.min(500,deadline-Date.now()))});
  if(mapped.error || mapped.status!==0) {observe({...psIdentity,state:"mapping-unavailable",lsofStatus:mapped.status});throw new Error("executable/cwd identity unavailable");}
  let field,cwd;const texts=[];
  for(const line of mapped.stdout.split("\n")) {
    if(line.startsWith("f"))field=line.slice(1);
    if(line.startsWith("n")) {if(field==="cwd")cwd=realpathSync(line.slice(1));if(field==="txt")try{texts.push(realpathSync(line.slice(1)));}catch{ /* unrelated optional text mapping */ }}
  }
  const executable=realpathSync(process.execPath);
  if(!texts.includes(executable) || !cwd) {observe({...psIdentity,state:"mapping-mismatch",cwd,nodeMapped:texts.includes(executable)});throw new Error("canonical Node executable/cwd not established");}
  const identity={...psIdentity,executable,cwd};observe({...identity,state:"running"});return identity;
}
function signature(value,secret) { return createHmac("sha256",secret).update(JSON.stringify(value)).digest("hex"); }
export function recordProcess(directory,secret,identity,extra={}) {
  const record={...identity,...extra,nonce:randomUUID()};
  writeFileSync(join(directory,`${record.pid}-${record.nonce}.json`),JSON.stringify({record,mac:signature(record,secret)}),{flag:"wx",mode:0o600});
  return record;
}
export function records(directory,secret) {
  return readdirSync(directory).filter(name=>name.endsWith(".json")).map(name=>{
    const value=JSON.parse(readFileSync(join(directory,name)));
    if(value.mac!==signature(value.record,secret)) throw new Error("unauthenticated ownership record");
    return value.record;
  });
}
const same=(a,b)=>a && a.pid===b.pid && a.uid===b.uid && a.birth===b.birth && a.executable===b.executable && a.cwd===b.cwd && a.commandHash===b.commandHash;
export async function cleanup({directory,secret,rootPid,deadline,receipt}) {
  const actions=[],errors=[],probes=[],terminal=[]; let lastLive=[],unknown=[];
  // One fixed cleanup deadline. Every action rechecks birth/executable/command.
  // macOS lacks pidfd: this bounds, but cannot eliminate, check→signal races.
  const termAt=Date.now()+150, killAt=Math.min(deadline-100,termAt+1000);
  const signalled=new Set();
  for(;;) {
    try {
      const entries=records(directory,secret), admitted=new Set([rootPid]);
      const reapsPath=join(directory,"child-reaps.jsonl");
      const reaps=existsSync(reapsPath)?readFileSync(reapsPath,"utf8").trim().split("\n").filter(Boolean).map(line=>{
        const value=JSON.parse(line);
        if(value.mac!==signature(value.record,secret)) throw new Error("unauthenticated child reaping receipt");
        return value.record;
      }):[];
      if(rootPid && !entries.some(item=>item.pid===rootPid) && probe(rootPid,deadline)) errors.push("live root has no authenticated birth record; refuse signalling");
      for(let pass=0;pass<entries.length+1;pass++) for(const item of entries) if(admitted.has(item.parentPid)
        && (!item.parentNonce || entries.some(parent=>parent.pid===item.parentPid && parent.nonce===item.parentNonce))) admitted.add(item.pid);
      lastLive=[];unknown=[];
      for(const item of entries) {
        if(item.pid===process.pid) continue;
        if(!admitted.has(item.pid)) { errors.push(`unresolved authenticated ancestry pid ${item.pid}`);unknown.push(item.pid);continue; }
        if(item.executable!==realpathSync(process.execPath)) { errors.push(`unapproved executable pid ${item.pid}`); continue; }
        const reap=reaps.find(reap=>same(reap.identity,item) && entries.some(parent=>
          parent.pid===reap.parentPid && parent.nonce===reap.parentNonce && admitted.has(parent.pid))
          && entries.some(launch=>launch.kind==="launch" && same(launch,reap.identity)
            && launch.parentPid===reap.parentPid && launch.parentNonce===reap.parentNonce));
        if(reap) {
          terminal.push({pid:item.pid,nonce:item.nonce,state:"owner-held-child-reaped",parentPid:reap.parentPid,
            parentNonce:reap.parentNonce,exitCode:reap.exitCode,signal:reap.signal});continue;
        }
        const held=heldChildren.get(item.pid), trusted=held && same(held.identity,item);
        // Only a real local ChildProcess handle can establish waitpid/reaping.
        // A file or JS exit trace cannot manufacture this evidence.
        if(trusted && (held.child.exitCode!==null || held.child.signalCode!==null)) {
          terminal.push({pid:item.pid,nonce:item.nonce,state:"held-child-reaped",exitCode:held.child.exitCode,signal:held.child.signalCode});continue;
        }
        let current,lastProbe;
        try {current=probe(item.pid,deadline,value=>{lastProbe=value;probes.push({at:Date.now(),nonce:item.nonce,expected:item,current:value});});}
        catch(error) {
          if(trusted && Date.now()<deadline-1000) {lastLive.push(item.pid);continue;}
          unknown.push(item.pid);throw error;
        }
        if(!current) {
          // ps can observe disappearance before Node dispatches the waitpid event.
          // Pump the loop and require the held handle's actual reaping proof.
          if(trusted) {
            if(Date.now()<deadline-1000) {lastLive.push(item.pid);continue;}
            errors.push(`held child not reaped within budget pid ${item.pid}`);unknown.push(item.pid);
          } else terminal.push({pid:item.pid,nonce:item.nonce,state:lastProbe?.state});
          continue;
        }
        if(!same(current,item)) {
          // Legitimate title/cwd changes never authorize a relaxed signal.
          // Allow cooperative reaping of the held object within the SAME budget.
          if(trusted && Date.now()<deadline-1000) {lastLive.push(item.pid);continue;}
          errors.push(`identity mismatch/refused pid ${item.pid}`);unknown.push(item.pid);continue;
        }
        lastLive.push(item.pid);
        if(Date.now()<termAt) continue; // allow already-requested cooperative shutdown
        const signal=Date.now()>=killAt?"SIGKILL":"SIGTERM", key=`${item.pid}:${item.birth}:${signal}`;
        if(!signalled.has(key)) {
          // No wildcard groups, pgrep, stale trace authority, or PID-only kill.
          const verified=probe(item.pid,deadline,value=>probes.push({at:Date.now(),nonce:item.nonce,expected:item,current:value}));
          if(!same(verified,item)) { errors.push(`identity changed/refused pid ${item.pid}`);unknown.push(item.pid);continue; }
          process.kill(item.pid,signal); signalled.add(key); actions.push({pid:item.pid,nonce:item.nonce,signal});
        }
      }
      if(!lastLive.length) break;
    } catch(error) { errors.push(error.message); }
    if(Date.now()>=deadline) { errors.push("cleanup deadline; live/unknown SUT processes remain"); break; }
    await new Promise(resolve=>setTimeout(resolve,25));
  }
  if(existsSync(join(directory,"issues.jsonl"))) errors.push("preload ownership/propagation issue; retain issues.jsonl");
  const result={actions,errors:[...new Set(errors)],live:[...new Set(lastLive)],unknown:[...new Set(unknown)],probes,terminal};
  if(receipt) writeFileSync(receipt,JSON.stringify(result,null,2),{flag:"wx"});
  return result;
}
export function installOwnership(childProcess) {
  const directory=process.env.MORINO_OWNERSHIP_DIR,secret=process.env.MORINO_OWNERSHIP_SECRET;
  if(!directory || !secret) throw new Error("missing authenticated process ownership");
  const deadline=Number(process.env.MORINO_CAPTURE_DEADLINE);
  const identity=probe(process.pid,deadline);
  if(!identity) throw new Error("current process identity unavailable");
  const root=realpathSync(process.env.MORINO_FIXTURE_ROOT);
  if(!(identity.cwd===root || identity.cwd.startsWith(`${root}/`))) throw new Error("current process outside isolated root");
  const own=recordProcess(directory,secret,identity,{parentPid:Number(process.env.MORINO_PARENT_PID)||process.ppid,parentNonce:process.env.MORINO_PARENT_NONCE,kind:"self"});
  process.on("exit",code=>appendFileSync(join(directory,"exits.jsonl"),`${JSON.stringify({pid:process.pid,nonce:own.nonce,code})}\n`));
  const original=childProcess.spawn;
  childProcess.spawn=function(...args) {
    const optionsIndex=Array.isArray(args[1])?2:1,options=args[optionsIndex]??{};
    const env={...(options.env??process.env),MORINO_PARENT_PID:String(process.pid),MORINO_PARENT_NONCE:own.nonce};
    const root=realpathSync(process.env.MORINO_FIXTURE_ROOT),cwd=realpathSync(options.cwd??process.cwd());
    if(!(cwd===root || cwd.startsWith(`${root}/`)) || env.MORINO_OWNERSHIP_SECRET!==secret
      || env.MORINO_OWNERSHIP_DIR!==directory
      || env.NODE_OPTIONS!==`--import=${fileURLToPath(new URL("./network-guard.mjs",import.meta.url))}`) throw new Error("refuse unisolated descendant launch");
    args[optionsIndex]={...options,env};
    const child=original.apply(this,args);
    child.once("spawn",()=>{
      try {
        const identity=probe(child.pid,deadline);
        if(identity) {
          recordProcess(directory,secret,identity,{parentPid:process.pid,parentNonce:own.nonce,kind:"launch"});holdChild(child,identity);
          // The original spawning process retains the ChildProcess object. Its
          // exit callback records actual reaping for the outer cleanup owner;
          // a descendant's own JS exit notification cannot replace this fact.
          child.once("exit",(exitCode,signal)=>{
            const record={identity,parentPid:process.pid,parentNonce:own.nonce,exitCode,signal};
            appendFileSync(join(directory,"child-reaps.jsonl"),`${JSON.stringify({record,mac:signature(record,secret)})}\n`,{mode:0o600});
          });
        }
      } catch(error) { appendFileSync(join(directory,"issues.jsonl"),`${JSON.stringify({error:error.message,pid:child.pid})}\n`); }
    });
    return child;
  };
}
