// Preload in the parent and inherited Node descendants. No TCP/DNS/fetch.
// Local Unix sockets beneath the isolated run root remain usable by the SUT.
import net from "node:net";
import http from "node:http";
import https from "node:https";
import tls from "node:tls";
import dns from "node:dns";
import dgram from "node:dgram";
import { isAbsolute, resolve, sep, dirname } from "node:path";
import { syncBuiltinESMExports } from "node:module";
import { appendFileSync,realpathSync,existsSync } from "node:fs";
import "./lifecycle.mjs";
const lifecycle = event => {
  if (process.env.MORINO_FIXTURE_TRACE) appendFileSync(process.env.MORINO_FIXTURE_TRACE,
    `${JSON.stringify({event,pid:process.pid,at:Date.now(),argv:process.argv})}\n`);
};
lifecycle("node-process-start");
process.on("exit",()=>lifecycle("node-process-exit"));
const deny = () => { throw new Error("fixture forbids network traffic"); };
globalThis.fetch = deny;
globalThis.WebSocket = class { constructor() { deny(); } };
http.request = http.get = https.request = https.get = tls.connect = deny;
for(const surface of [dns,dns.promises,dns.Resolver.prototype,dns.promises.Resolver.prototype]) {
  for(let current=surface;current && current!==Object.prototype;current=Object.getPrototypeOf(current))
    for(const key of Object.getOwnPropertyNames(current)) if(/^(lookup|resolve|reverse)/.test(key) && typeof current[key]==="function") current[key]=deny;
}
dgram.createSocket=deny;
for(const key of Object.getOwnPropertyNames(dgram.Socket.prototype))
  if(typeof Object.getOwnPropertyDescriptor(dgram.Socket.prototype,key)?.value==="function" && !["constructor","close","ref","unref","address","getRecvBufferSize","getSendBufferSize","getSendQueueSize","getSendQueueCount"].includes(key)) dgram.Socket.prototype[key]=deny;
function privatePath(path) {
  // Only unambiguous absolute Unix paths; Node interprets numeric strings as
  // TCP ports even though path.resolve would place them in the private cwd.
  if (typeof path !== "string" || !isAbsolute(path)) return false;
  try {
    const root=realpathSync(process.env.MORINO_FIXTURE_ROOT),parent=existsSync(path)?dirname(realpathSync(path)):realpathSync(dirname(resolve(path)));
    return parent===root || parent.startsWith(`${root}${sep}`);
  } catch { return false; }
}
const connect = net.Socket.prototype.connect;
net.Socket.prototype.connect = function (...args) {
  const options = Array.isArray(args[0]) ? args[0][0] : args[0];
  const path = typeof options === "string" ? options : options?.path;
  if (options?.port !== undefined || options?.fd !== undefined || !privatePath(path)) return deny();
  return connect.apply(this, args);
};
const listen=net.Server.prototype.listen;
net.Server.prototype.listen=function(...args) {
  const path=typeof args[0]==="string"?args[0]:args[0]?.path;
  if(args[0]?.port !== undefined || args[0]?.fd !== undefined || !privatePath(path)) return deny();
  return listen.apply(this,args);
};
syncBuiltinESMExports();
