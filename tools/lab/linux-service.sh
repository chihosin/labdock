#!/bin/sh
set -eu
exec docker run --rm -i --pull=never --platform linux/arm64 --network none \
    --read-only --tmpfs /tmp:size=1m,mode=1777 --user 65534:65534 --cap-drop=ALL --security-opt=no-new-privileges \
    --cpus=1 --memory=256m --memory-swap=256m \
    --mount "type=bind,src=${LABDOCK_ARM_BIN:-$PWD/target/aarch64-unknown-linux-musl/release/labdock},dst=/labdock,readonly" \
    --entrypoint node node:22-bookworm-slim - <<'JS'
const assert = require('node:assert/strict')
const {execFileSync, spawn, spawnSync} = require('node:child_process')
const {once} = require('node:events')
const net = require('node:net')
const id = 'serial-1234567890ab12345678'
const args = ['serve','--publish',id,'--bind']
const run = (...args) => JSON.parse(execFileSync('/labdock',args,{env:{PATH:''}}))
assert.deepEqual(run('discover').interfaces, [])
assert.equal(spawnSync('/labdock',[...args,'100.64.0.1:0','--state-dir','/tmp/paired']).status,1)
const svc = spawn('/labdock',[...args,'127.0.0.1:0'],{env:{PATH:''}})
const limit = setTimeout(()=>{svc.kill(); process.exit(1)},8000)
async function check(){
  const [data] = await once(svc.stdout,'data')
  const ready = JSON.parse(data)
  assert.equal(ready.fixture_only,false)
  const inv = run('--endpoint',ready.endpoint,'list')
  assert.equal(inv.instance_id,ready.instance_id)
  assert.deepEqual(inv.interfaces.map(i=>[i.id,i.state]),[[id,'offline']])
  for(const [op,fields,code] of [
    ['debug',{},'unsupported'], ['upgrade',{},'unsupported'], ['flash',{},'unsupported'],
    ['serial',{settings:{dtr:false}},'unsupported'],
    ['serial',{settings:{baudrate:921600}},'unsupported'],
    ['serial',{settings:{stopbits:1.5}},'unsupported'],
    ['serial',{interface:'serial-00'},'not_found'],['serial',{},'offline']
  ]){
    const sock=net.createConnection(Number(ready.endpoint.split(':')[1]),'127.0.0.1')
    const payload=Buffer.from(JSON.stringify({op,v:1,interface:id,controller:'local',...fields}))
    const header=Buffer.alloc(4)
    header.writeUInt32BE(payload.length)
    sock.write(Buffer.concat([header,payload]))
    const parts=[]
    for await (const part of sock) parts.push(part)
    assert.equal(JSON.parse(Buffer.concat(parts).subarray(4)).code,code)
  }
  const cli = spawnSync('/labdock',['--endpoint',ready.endpoint,'serial',id,'--stopbits','1','--duration','1'])
  assert.match(cli.stderr.toString(), /offline/)
  svc.kill()
  assert.equal((await once(svc,'exit'))[0],0)
  const autoArgs=['serve','--mode','auto','--no-tui','--bind','127.0.0.1:0']
  assert.equal(spawnSync('/labdock',[...autoArgs,'--publish',id],{timeout:2000}).status,1)
  const automatic=spawn('/labdock',autoArgs,{env:{PATH:''}})
  try{
    const [boot]=await once(automatic.stdout,'data')
    const {endpoint,instance_id}=JSON.parse(boot)
    const empty=run('--endpoint',endpoint,'list')
    assert(empty.features.includes('serial_control'))
    assert.equal(empty.mode,'auto')
    assert.equal(empty.instance_id,instance_id)
    assert.equal(empty.fixture_only,false)
    assert.deepEqual(empty.interfaces,[])
  }finally{
    automatic.kill()
    await once(automatic,'exit')
  }
  const fixture=spawn('/labdock',['serve','--fixture-only','--no-tui','--bind','127.0.0.1:0'])
  try {
    const [boot]=await once(fixture.stdout,'data')
    const {endpoint}=JSON.parse(boot)
    const cli=['--endpoint',endpoint,'--json','serial','serial-01']
    for (const action of ['bootloader','reset']) {
      const out=execFileSync('/labdock',[...cli,'--action',action,'--wiring','native'],{timeout:3000})
      const [state,ack]=out.toString().trim().split('\n').map(row=>JSON.parse(row))
      assert.equal(state.state,'connected')
      assert.equal(ack.control.action,action)
      assert.equal(ack.control.simulated,true)
      assert.equal(ack.control.settings.dtr,false)
      assert.equal(ack.control.settings.rts,false)
    }
    console.log('Linux serial control fixture passed')
  } finally {fixture.kill();await once(fixture,'exit')}
  const lines=spawn('/labdock',[...args,'127.0.0.1:0','--r2-line-settings',id],{env:{PATH:''}})
  try{
    const [boot]=await once(lines.stdout,'data')
    const endpoint=JSON.parse(boot).endpoint
    for(const [baud,parity,expected] of [[460800,'N','offline'],[921600,'N','offline'],[2000000,'N','offline'],[2400,'E','offline'],[1200,'N','unsupported'],[2400,'N','unsupported']]){
      const attempt=spawnSync('/labdock',['--endpoint',endpoint,'serial',id,'--baudrate',String(baud),'--parity',parity,'--duration','1'])
      assert.equal(attempt.status,1)
      assert(attempt.stderr.toString().includes(expected))
    }
  }finally{
    lines.kill()
    await once(lines,'exit')
  }
  const fs=require('node:fs')
  const hash=require('node:crypto').createHash('sha256')
  const identity='123:synthetic:port'
  const key='serial-'+hash.update(identity).digest('hex').slice(0,20)
  const item={kind:'serial',id:key,identity,strong_identity:true,name:'Lab',alias:'offline bench',path:'/dev/ttyACM0'}
  const manual=['serve','--mode','manual','--state-dir','/tmp/state','--config','/tmp/config','--bind','127.0.0.1','--port','0']
  fs.writeFileSync('/tmp/config',JSON.stringify({interfaces:[{...item,identity:'wrong'}]}))
  assert.equal(spawnSync('/labdock',manual,{timeout:2000}).status,1)
  const dataFile=JSON.stringify({interfaces:[item]})
  fs.writeFileSync('/tmp/config',dataFile)
  const imported=spawn('/labdock',manual,{env:{PATH:''}})
  try {
    const [ready]=await once(imported.stdout,'data')
    const snapshot=run('--endpoint',JSON.parse(ready).endpoint,'list')
    assert.deepEqual(snapshot.interfaces.map(i=>[i.id,i.alias,i.state]),[[key,'offline bench','offline']])
    assert(!snapshot.features.includes('debug_once'))
    assert(fs.existsSync('/tmp/state/service.lock'))
    assert.equal(fs.readFileSync('/tmp/config','utf8'),dataFile)
  } finally {
    imported.kill()
    assert.equal((await once(imported,'exit'))[0],0)
  }
  const storage = [...manual,'--staging-dir','/tmp/scratch','--staging-mib','8']
  fs.mkdirSync('/tmp/scratch',{mode:0o700})
  const deny = cmd => assert.equal(spawnSync('/labdock',cmd,{timeout:1000}).status,1)
  deny([...manual,'--staging-dir','/tmp/state'])
  fs.renameSync('/tmp/state','/tmp/previous')
  deny(storage)
  assert(!fs.existsSync('/tmp/state'))
  fs.renameSync('/tmp/previous','/tmp/state')
  const daemon = spawn('/labdock',storage)
  try {
    const [boot] = await once(daemon.stdout,'data')
    const endpoint = JSON.parse(boot).endpoint
    deny(storage)
    fs.renameSync('/tmp/state','/tmp/previous')
    fs.mkdirSync('/tmp/state',{mode:0o700})
    assert.equal(run('--endpoint',endpoint,'list').draining,true)
    assert.equal(spawnSync('/labdock',['--endpoint',endpoint,'serial',key,'--duration','1']).status,1)
  } finally { daemon.kill(); await once(daemon,'exit') }
  fs.rmdirSync('/tmp/state')
  fs.renameSync('/tmp/previous','/tmp/state')
  const savedLock = fs.statSync('/tmp/state/service.lock').ino
  const protectedHost=spawn('/labdock',storage)
  let saved
  try {
    const [boot] = await once(protectedHost.stdout,'data')
    saved = JSON.parse(boot)
    fs.chmodSync('/tmp/state',0o500)
    assert.equal(run('--endpoint',saved.endpoint,'list').draining,true)
    fs.chmodSync('/tmp/state',0o700)
    // Restoring permissions must not silently reopen admission.
    assert.equal(run('--endpoint',saved.endpoint,'list').draining,true)
    const sock=net.createConnection(Number(saved.endpoint.split(':')[1]),'127.0.0.1')
    const payload=Buffer.from(JSON.stringify({v:1,op:'serial',interface:key,controller:'test'}))
    const header=Buffer.alloc(4)
    header.writeUInt32BE(payload.length)
    sock.write(Buffer.concat([header,payload]))
    const reply=[]
    for await(const b of sock) reply.push(b)
    assert.equal(JSON.parse(Buffer.concat(reply).subarray(4)).code,'busy')
  } finally {
    protectedHost.kill()
    assert.equal((await once(protectedHost,'exit'))[0],0)
  }
  const resume=[...storage]
  resume[resume.indexOf('--port')+1]=saved.endpoint.split(':')[1]
  fs.writeFileSync('/tmp/config','{')
  deny(resume)
  fs.writeFileSync('/tmp/config',dataFile)
  const restored=spawn('/labdock',resume)
  try {
    const [boot]=await once(restored.stdout,'data')
    const ready=JSON.parse(boot)
    assert.equal(ready.endpoint,saved.endpoint)
    assert.notEqual(ready.instance_id,saved.instance_id)
    const snapshot=run('--endpoint',ready.endpoint,'list')
    assert.equal(snapshot.draining,false)
    assert.deepEqual(snapshot.interfaces.map(r=>[r.id,r.alias]),[[key,'offline bench']])
    assert.equal(fs.statSync('/tmp/state/service.lock').ino,savedLock)
  } finally {restored.kill();assert.equal((await once(restored,'exit'))[0],0)}
  console.log('state write loss, rejection, failed startup and same-port restore passed')
  const late=spawn('/labdock',[...args,'100.64.0.1:0','--state-dir','/tmp/paired','--wait-network'])
  try {
    await new Promise(r=>setTimeout(r,300))
    assert.equal(late.exitCode,null)
    assert.equal(late.stdout.readableLength,0)
  } finally { if (late.exitCode===null) {late.kill(); await once(late,'exit')} }
  clearTimeout(limit)
  console.log('physical service admission and offline checks passed')
}
check().catch(err=>{svc.kill();throw err})
JS
