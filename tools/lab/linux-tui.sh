#!/bin/sh
set -eu
exec docker run --rm -i --pull=never --platform linux/arm64 --network none \
  --read-only --tmpfs /tmp:size=100m,mode=1777 --user 65534:65534 --cap-drop=ALL --security-opt=no-new-privileges \
  --cpus=1 --memory=256m --memory-swap=256m \
  --mount "type=bind,src=${LABDOCK_ARM_BIN:-$PWD/target/aarch64-unknown-linux-musl/release/labdock},dst=/labdock,readonly" \
  --entrypoint node node:22-bookworm-slim - <<'JS'
const {spawn,execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')
const fs=require('node:fs')
function exercise(args,steps,command="/labdock serve --state-dir /tmp/host --bind 127.0.0.1:0 ") {
  return new Promise((resolve,reject)=>{
    const child=spawn('script',['-qefc','stty rows 24 cols 120; before=$(stty -g); '+command+args+' && test "$before" = "$(stty -g)"','/dev/null'])
    let buffer='',endpoint
    const timeout=setTimeout(()=>{child.kill();reject(Error('waiting for '+steps[0]))},10000)
    child.stdout.setEncoding('utf8').on('data',text=>{
      buffer+=text
      endpoint ||= buffer.match(/127\.0\.0\.1:\d+(?=\D)/)?.[0]
      if(steps.length && buffer.includes(steps[0][0])){
        buffer=''
        const action=steps.shift()[1]
        if (typeof action==='function') {action(endpoint);child.stdin.write('2')}
        else child.stdin.write(action)
      }
    })
    child.stderr.pipe(process.stderr)
    child.on('close',code=>{
      clearTimeout(timeout)
      if (code!==0 || steps.length) reject(Error('incomplete terminal check'))
      else resolve()
    })
  })
}
async function main(){
  await exercise('',[['Auto','q'],['draining','q']])
  const args='--publish serial-00000000000000000000'
  await exercise(args,[['LOCAL ONLY','t'],['No tasks','l'],['Listening','de'],['Alias:','Desk\t'],['Board:','Dev Kit\r'],['Alias saved','q'],['draining','q']])
  await exercise(args,[['Desk','\r'],['Device details','\x1b'],['Dev Kit','?'],['Shortcuts','\x1b'],['LOCAL ONLY','q'],['draining','q']])
  process.env.XDG_STATE_HOME='/tmp/user'
  const owner=spawn('/labdock',['serve','--state-dir','/tmp/host','--bind','127.0.0.1:0','--no-tui','--require-pairing',...args.split(' ')])
  try {
    const [line]=await require('node:events').once(owner.stdout,'data')
    const {endpoint,instance_id}=JSON.parse(line)
    const pair=spawn('/labdock',['--json','pair',endpoint,'--name','lab'])
    const [request]=await require('node:events').once(pair.stdout,'data')
    const {id,code}=JSON.parse(request)
    execFileSync('/labdock',['clients','--socket','/tmp/host/admin.sock','approve',id,'--code',code])
    assert.equal((await require('node:events').once(pair,'exit'))[0],0)
    const inventory=()=>JSON.parse(execFileSync('/labdock',['--endpoint',endpoint,'--json','list']))
    await exercise('',[
      // Both pages advertise "4 Clients" and "MANAGE". Wait for the page body.
      ['MANAGE','4'],['1 paired','4'],['Desk','e'],['Alias:','\x15LinuxKit\r'],['Labels saved','p'],
      ['Pause USB device','y'],['Enable','x'],['Restart LabDock','y'],
      ['Service restarted',()=>{assert.notEqual(inventory().instance_id,instance_id);assert.deepEqual(inventory().interfaces,[])}],
      ['No tasks','dp'],['Enable USB device','y'],['Device enabled','q']
    ],'/labdock --profile lab dashboard')
    assert.equal(inventory().interfaces[0].alias,'LinuxKit')
  } finally {
    owner.kill()
    await require('node:events').once(owner,'exit')
  }
  const fixture=spawn('/labdock',['serve','--fixture-only','--no-tui','--bind','127.0.0.1:0'])
  let monitor
  try {
    const [line]=await require('node:events').once(fixture.stdout,'data')
    const {endpoint}=JSON.parse(line)
    await exercise('',[
      ['Watching','\x14w'],['Interactive','before-reset'],['before-reset',()=>fixture.kill('SIGUSR2')],
      ['Reconnecting','\x14wignored'],['Watching','\x14w'],['Interactive','after-reset'],['after-reset','\x1d']
    ],'/labdock --endpoint '+endpoint+' serial serial-01 --monitor')
    monitor=spawn('/labdock',['--endpoint',endpoint,'--json','serial','serial-00','--monitor'])
    let output=''
    monitor.stdout.on('data',chunk=>{output+=chunk.toString()})
    for(let i=0; i<50 && !output.includes('"event":"console"'); i++)
      await new Promise(resolve=>setTimeout(resolve,50))
    assert(output.includes('"event":"console"'))
    await exercise('',[
      ['serial-00','/serial-00\r'],['serial-00','m'],['Watching','w'],['Interactive','Q'],
      ['Q','\x14h'],['[History · 1 B]','\x14w'],['Watching','q'],['Console detached','q']
    ],'/labdock --endpoint '+endpoint+' dashboard')
    const replay=execFileSync('/labdock',['--endpoint',endpoint,'--json','serial','serial-00','--watch','--replay','--duration','0.2'],{timeout:3000})
    const frames=replay.toString().trim().split('\n').map(row=>JSON.parse(row))
    assert.deepEqual(frames.filter(r=>r.event==='history'||r.event==='data').map(r=>[r.event,r.data]),[['history','UQ==']])
    const inventory=JSON.parse(execFileSync('/labdock',['--endpoint',endpoint,'list']))
    assert.equal(inventory.open_attempts,3)
    assert.equal(inventory.interfaces.find(i=>i.id==='serial-00').console.observers,1)
    assert(output.includes('"data":"UQ=="'))
  } finally {
    monitor?.kill()
    fixture.kill()
    await require('node:events').once(fixture,'exit')
  }
  fs.writeFileSync('/tmp/sample','fixture')
  await exercise('--fixture-only --fixture-jobs /tmp/jobs',[
    ['serial-00','/probe-fixture\r'],['serial-30',' '],['serial-30',' '],
    ['probe-fixture',addr=>execFileSync('/labdock',['--endpoint',addr,'--json','flash','probe-fixture','--target','nrf54l','--fixture-only','--image','/tmp/sample@0','--receipts','/tmp/receipts','--wait'])],
    ['succeeded','\r'],['Verification','\x1b'],['succeeded','q'],['draining','q']
  ])
  console.log('Linux PTY persistence, composite grouping, job details, drain and terminal restoration passed')
}
main().catch(e=>{console.error(e);process.exitCode=1})
JS
