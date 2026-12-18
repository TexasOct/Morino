// Synthetic process/network safety only: never imports Pi or its producer.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { spawnSync,spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { cleanup,probe,recordProcess,holdChild } from "../support/ownership.mjs";

const macOS = { skip: process.platform !== "darwin" };

test("held synthetic ChildProcess title/cwd transition cooperatively reaps without relaxed signalling",macOS,async()=>{
  const root=realpathSync(mkdtempSync(join(tmpdir(),"octarium-transition-helper-"))),directory=join(root,"processes"),secret="synthetic-transition";
  mkdirSync(directory);mkdirSync(join(root,"after"));
  const child=spawn(process.execPath,["-e",'console.log("ready");process.stdin.once("data",()=>{process.title="pi";process.chdir("after");console.log("changed");setTimeout(()=>process.exit(0),350);});setTimeout(()=>process.exit(2),2000);'],{cwd:root,stdio:["pipe","pipe","pipe"]});
  await new Promise(resolve=>child.stdout.once("data",resolve));
  const identity=probe(child.pid,Date.now()+1000);recordProcess(directory,secret,identity,{parentPid:process.pid});holdChild(child,identity);
  try {
    const changed=new Promise(resolve=>child.stdout.once("data",resolve));child.stdin.write("change");await changed;
    const current=probe(child.pid,Date.now()+1000);assert.notEqual(current.commandHash,identity.commandHash);assert.notEqual(current.cwd,identity.cwd);
    const result=await cleanup({directory,secret,rootPid:child.pid,deadline:Date.now()+2500,receipt:join(root,"transition.json")});
    assert.deepEqual(result.errors,[]);assert.deepEqual(result.actions,[]);assert.deepEqual(result.live,[]);
    assert.ok(result.terminal.some(item=>item.state==="held-child-reaped"&&item.exitCode===0));
    assert.ok(result.probes.some(item=>item.current.state==="running" && item.current.birth===item.expected.birth && item.current.commandHash!==item.expected.commandHash));
  } finally {child.stdin.end();await cleanup({directory,secret,rootPid:child.pid,deadline:Date.now()+2500});}
  console.log(`preserved synthetic title transition: ${root}`);
});

test("guard blocks actual Node network surfaces, allows canonical private sockets and propagates to descendants",macOS,async()=>{
  const guard=fileURLToPath(new URL("../support/network-guard.mjs",import.meta.url));
  const root=realpathSync(mkdtempSync("/tmp/octarium-network-helper-"));
  const directory=join(root,"processes");mkdirSync(directory);
  const script=`import assert from "node:assert/strict"; import net from "node:net"; import dns from "node:dns";
    import dgram from "node:dgram"; import http from "node:http";import https from "node:https";import tls from "node:tls";
    import {symlinkSync} from "node:fs";import {spawn} from "node:child_process";
    assert.throws(()=>fetch("https://network-forbidden.invalid"),/forbids network/);
    assert.throws(()=>new WebSocket("ws://network-forbidden.invalid"),/forbids network/);
    for(const operation of [()=>http.get("http://network-forbidden.invalid"),()=>https.request("https://network-forbidden.invalid"),()=>tls.connect(443),()=>dgram.createSocket("udp4")]) assert.throws(operation,/forbids network/);
    const udp=new dgram.Socket("udp4");for(const operation of [()=>udp.bind(0),()=>udp.connect(53,"127.0.0.1"),()=>udp.send("x",53,"127.0.0.1"),()=>udp.sendto("x",0,1,53,"127.0.0.1"),()=>udp.addMembership("224.0.0.1")]) assert.throws(operation,/forbids network/);
    assert.throws(()=>net.connect(443,"network-forbidden.invalid"),/forbids network/);
    for (const operation of [()=>net.connect("443"),()=>net.createServer().listen("8080"),()=>net.connect({path:"/tmp/private.sock",port:443})]) assert.throws(operation,/forbids network/);
    assert.throws(()=>spawn(process.execPath,["-e",""],{env:{...process.env,NODE_OPTIONS:process.env.NODE_OPTIONS.replace("network-guard.mjs","lifecycle.mjs")}}),/unisolated descendant/);
    for(const surface of [dns,dns.promises,new dns.Resolver(),new dns.promises.Resolver()]) for(const name of ["lookup","lookupService","resolve","resolve4","resolve6","resolveAny","resolveCaa","resolveCname","resolveMx","resolveNaptr","resolveNs","resolvePtr","resolveSoa","resolveSrv","resolveTxt","reverse"]) {
      if(typeof surface[name]==="function") assert.throws(()=>surface[name]("network-forbidden.invalid",()=>{}),/forbids network/);
    }
    symlinkSync("/tmp",process.env.MORINO_FIXTURE_ROOT+"/escape");
    assert.throws(()=>net.connect(process.env.MORINO_FIXTURE_ROOT+"/escape/not-owned.sock"),/forbids network/);
    const path=process.env.MORINO_FIXTURE_ROOT+"/private.sock";
    const server=net.createServer(socket=>socket.end("private"));
    await new Promise(resolve=>server.listen(path,resolve));
    await new Promise((resolve,reject)=>{const socket=net.connect(path);socket.on("error",reject);socket.on("data",bytes=>assert.equal(bytes.toString(),"private"));socket.on("end",resolve);});
    await new Promise(resolve=>server.close(resolve));
    const child=spawn(process.execPath,["--input-type=module","-e",'import assert from "node:assert/strict"; import dgram from "node:dgram";assert.throws(()=>dgram.createSocket("udp4"),/forbids network/);console.log("descendant guard active");'],{stdio:["ignore","pipe","pipe"]});
    let text="";child.stdout.on("data",bytes=>text+=bytes);await new Promise(resolve=>child.on("exit",code=>{assert.equal(code,0);resolve();}));assert.match(text,/descendant guard active/);`;
  const result=spawnSync(process.execPath,["--input-type=module","-e",script],{encoding:"utf8",cwd:root,timeout:5000,
    env:{PATH:process.env.PATH,HOME:root,MORINO_FIXTURE_ROOT:root,MORINO_OWNERSHIP_DIR:directory,MORINO_OWNERSHIP_SECRET:"synthetic-test-capability",MORINO_CAPTURE_DEADLINE:String(Date.now()+10000),NODE_OPTIONS:`--import=${guard}`}});
  assert.equal(result.status,0,result.stderr);
  const receipt=await cleanup({directory,secret:"synthetic-test-capability",rootPid:result.pid,deadline:Date.now()+2000});
  assert.deepEqual(receipt.errors,[]);
  assert.ok(receipt.terminal.some(item=>item.state==="owner-held-child-reaped" && item.exitCode===0));
  const reaps=join(directory,"child-reaps.jsonl");
  const value=JSON.parse(readFileSync(reaps,"utf8").trim());
  value.record.exitCode=99;
  writeFileSync(reaps,`${JSON.stringify(value)}\n`);
  const refused=await cleanup({directory,secret:"synthetic-test-capability",rootPid:result.pid,deadline:Date.now()+500});
  assert.ok(refused.errors.includes("unauthenticated child reaping receipt"));
});

test("synthetic ownership refuses changed identity and escalates only authenticated detached Node helpers",macOS,async()=>{
  assert.ok(probe(process.pid,Date.now()+2000),"identity backend preflight before allocating child");
  const root=realpathSync(mkdtempSync(join(tmpdir(),"octarium-cleanup-helper-"))),secret="synthetic-capability";
  const wrong=join(root,"wrong"),owned=join(root,"owned");mkdirSync(wrong);mkdirSync(owned);
  const child=spawn(process.execPath,["-e",'process.on("SIGTERM",()=>{});console.log("ready");setInterval(()=>{},1000)'],{cwd:root,stdio:["ignore","pipe","pipe"],detached:true});
  await new Promise(resolve=>child.stdout.once("data",resolve));
  const identity=probe(child.pid,Date.now()+1000);
  recordProcess(owned,secret,identity,{parentPid:process.pid});
  try {
  recordProcess(wrong,secret,{...identity,birth:"wrong birth"},{parentPid:process.pid});
  const refused=await cleanup({directory:wrong,secret,rootPid:child.pid,deadline:Date.now()+2000,receipt:join(root,"refused.json")});
  assert.ok(refused.errors.some(error=>error.includes("identity mismatch")));assert.equal(refused.actions.length,0);assert.equal(child.exitCode,null);
  const stopped=await cleanup({directory:owned,secret,rootPid:child.pid,deadline:Date.now()+2500,receipt:join(root,"stopped.json")});
  assert.deepEqual(stopped.errors,[]);assert.deepEqual(stopped.live,[]);
  assert.ok(stopped.actions.some(action=>action.signal==="SIGTERM"));assert.ok(stopped.actions.some(action=>action.signal==="SIGKILL"));
  } finally { await cleanup({directory:owned,secret,rootPid:child.pid,deadline:Date.now()+2500}); }
});
