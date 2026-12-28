#!/bin/sh
set -eu
test -f "$1"
exec docker run --rm -i --pull=never --platform linux/arm64 --network none \
    --read-only --cap-drop=ALL --security-opt=no-new-privileges \
    --cpus=1 --memory=256m --memory-swap=256m --tmpfs /tmp:size=2m,mode=700 --tmpfs /scratch:size=100m,mode=700 \
    --mount "type=bind,src=${LABDOCK_ARM_BIN:-$PWD/target/aarch64-unknown-linux-musl/release/labdock},dst=/labdock,readonly" \
    --mount "type=bind,src=$1,dst=/image,readonly" \
    --entrypoint node node:22-bookworm-slim - <<'JS'
const assert = require('node:assert/strict')
const {spawn,spawnSync} = require('node:child_process')
const {once} = require('node:events')
const {createHash,randomUUID} = require('node:crypto')
const fs = require('node:fs')
const net = require('node:net')
const sha = data=>createHash('sha256').update(data).digest('hex')
let image=fs.readFileSync('/image')
assert.equal(sha(image),'34283b6c36edf5fc3d6c39c43b8a59e20aa6845b1f3dade724390886f6988c5a')
const identity='123:synthetic:port'
const board='serial-'+sha(identity).slice(0,20)
const task=randomUUID()
function approve(action) {
    fs.writeFileSync('/tmp/grants', JSON.stringify({[board]:{grant:task,serial_sha256:sha('none'),action}}),{mode:0o600})
}
const dir='/tmp/'
let child
function frame(data,kind) {
    const head=Buffer.alloc(kind?16:4)
    head.writeUInt32BE(head.length-4+data.length)
    if(kind){head[4]=kind;head[15]=1}
    return Buffer.concat([head,data])
}
async function start(){
    child=spawn('/labdock',['serve','--bind','127.0.0.1:0','--publish',board,'--grants','/tmp/grants','--staging-dir','/scratch','--staging-mib','16'],{stdio:['ignore','pipe','inherit']})
    return JSON.parse((await once(child.stdout,'data'))[0])
}
async function stop(){
    child.kill()
    assert.equal((await once(child,'exit'))[0],0)
}
async function upload(server,wrong,corrupt,rewrite=false,invalidTarget=null, fault='') {
    const s=net.createConnection(Number(server.endpoint.split(':')[1]),'127.0.0.1')
    const msg={v:1,op:'upgrade',version:2,purpose:'managed_c6',target:'esp32c6',controller:'test',interface:board,expected_identity:identity,expected_instance_id:server.instance_id,task_id:task,files:[{address:wrong?4:0,format:'bin',size:image.length,sha256:sha(image)}]}
    if(invalidTarget==='r2'){
        msg.purpose='managed_r2'
        msg.target='nrf54l15'
        msg.files[0].address=0x20000
    }
    if(rewrite)msg.rewrite_matching=true
    if(fault==='stale')msg.previous_md5='1'.repeat(32)
    if(fault==='preserve')msg.previous_md5='0'.repeat(32)
    s.write(frame(Buffer.from(JSON.stringify(msg))))
    const reader=s[Symbol.asyncIterator]()
    let data=Buffer.alloc(0)
    async function read(binary){
        while(data.length<4||data.length<data.readUInt32BE()+4){
            const part=await reader.next()
            assert(!part.done)
            data=Buffer.concat([data,part.value])
        }
        const msg=JSON.parse(data.subarray(binary?16:4,data.readUInt32BE()+4))
        data=data.subarray(data.readUInt32BE()+4)
        return msg
    }
    const reply=await read(false)
    if(wrong||rewrite||fault==="stale"){assert.equal(reply.code,'unapproved');s.destroy();return}
    if(fault==='restarted'){
        assert.equal(reply.code,'reconcile_required')
        assert(!fs.existsSync('/scratch/stage-'+server.instance_id+'/'+task))
        s.destroy()
        return
    }
    assert.equal(reply.event,'upgraded')
    if(fault==='kill'){
        const stage='/scratch/stage-'+server.instance_id+'/'+task
        s.write(frame(Buffer.concat([Buffer.alloc(10),image.subarray(0,4096)]),7))
        for(let i=0;i<100;i++){
            const handles=fs.readdirSync('/proc/'+child.pid+'/fd')
            if(handles.some(n=>{
                try{
                    const fd='/proc/'+child.pid+'/fd/'+n
                    return fs.readlinkSync(fd).startsWith(stage+'/') && fs.statSync(fd).size>=4096
                }
                catch{return false}
            }))break
            await new Promise(done=>setTimeout(done,5))
            assert(i<99,'no staging file open')
        }
        child.kill('SIGKILL')
        await once(child,'exit')
        s.destroy()
        assert.deepEqual(fs.readdirSync(stage),[])
        assert(!fs.existsSync(dir+task+'.request'))
        return
    }
    if(fault==='full'){
        // Exhaust only the isolated tmpfs after reservation and before the first write.
        const filler='/scratch/full'
        const fd=fs.openSync(filler,'wx')
        try{
            const page=Buffer.alloc(65536)
            assert.throws(()=>{for(let i=0;i<2000;i++)fs.writeSync(fd,page)},{code:'ENOSPC'})
            // Tokio may report the first buffered write failure on the next write.
            for(const offset of [0,4096]){
                const piece=Buffer.concat([Buffer.alloc(10),image.subarray(offset,offset+4096)])
                piece.writeBigUInt64BE(BigInt(offset),2)
                s.write(frame(piece,7))
            }
            assert.equal((await read(true)).code,'io')
        }finally{
            fs.closeSync(fd)
            fs.unlinkSync(filler)
            s.destroy()
        }
        return
    }
    for(let offset=0;offset<image.length;offset+=32768){
        const piece=Buffer.concat([Buffer.alloc(10),image.subarray(offset,offset+32768)])
        piece.writeBigUInt64BE(BigInt(offset),2)
        if(corrupt&&offset===0)piece[10]^=1
        s.write(frame(piece,7))
    }
    if(!corrupt)s.write(frame(Buffer.alloc(0),8))
    const result=await read(true)
    if(corrupt||invalidTarget)assert.equal(result.code,'invalid')
    else if(result.event==='error')assert.equal(result.code,'reconcile_required')
    else assert.equal(result.event,'accepted')
    s.destroy()
    return result.event
}
async function run(){
    const original=image
    for(const family of ['r2','c6']){
        image=Buffer.alloc(4096)
        const action={type:family+'_program',address:family==='r2'?0x20000:0,size:image.length,sha256:sha(image)}
        if(family==='r2')action.previous_sha256=sha('old')
        else action.previous_md5='0'.repeat(32)
        approve(action)
        const invalid=await start()
        if(family==='c6')await upload(invalid,false,false,false,family,'stale')
        await upload(invalid,false,false,false,family,family==='c6'?'preserve':'')
        assert(!fs.existsSync(dir+task+'.request'))
        await stop()
    }
    const crypto=require('node:crypto')
    const keys=crypto.generateKeyPairSync('ed25519')
    const der=keys.publicKey.export({type:'spki',format:'der'})
    const body=Buffer.alloc(0x810)
    body.writeUInt32LE(0x96f3b83d)
    body[9]=8
    body[12]=16
    body.writeUInt32LE(0x20010000,0x800)
    body.writeUInt32LE(0x20809,0x804)
    const digest=Buffer.from(sha(body),'hex')
    const signature=crypto.sign(null,digest,keys.privateKey)
    signature[1]^=1
    image=Buffer.concat([body,Buffer.from([7,0x69,144,0,16,0,32,0]),digest,
        Buffer.from([1,0,32,0]),Buffer.from(sha(der),'hex'),Buffer.from([0x24,0,64,0]),signature])
    approve({type:'r2_program',address:0x20000,size:image.length,sha256:sha(image),
        previous_sha256:sha('old'),public_key_der_hex:der.toString('hex')})
    const forged=await start()
    await upload(forged,false,false,false,'r2')
    assert(!fs.existsSync(dir+task+'.request'))
    await stop()
    image=original
    approve({type:'c6_program35_sectors'})
    await upload(await start(),false,false,false,null,'kill')
    const full=await start()
    await upload(full,false,false,false,null,'full')
    assert(!fs.existsSync(dir+task+'.request'))
    assert(!fs.readdirSync(dir).some(file=>file.endsWith('.pending')))
    await stop()
    let server=await start()
    await upload(server,true,false)
    await upload(server,false,false,true)
    await upload(server,false,true)
    assert(!fs.existsSync(dir+task+'.request'))
    await stop()
    server=await start()
    assert.equal(await upload(server,false,false),'accepted')
    const query=spawnSync('/labdock',['--endpoint',server.endpoint,'job',task,'--wait','--expected-instance-id',server.instance_id])
    assert.equal(query.status,1)
    const result=JSON.parse(query.stdout)
    assert.equal(result.id,task)
    assert.equal(result.state,'failed')
    assert.equal(result.programmed,false)
    assert(!('verification' in result))
    await stop()
    assert(fs.existsSync(dir+task+'.request'))
    const issued=JSON.parse(fs.readFileSync(dir+task+'.request'))
    assert.equal(issued.instance_id,server.instance_id)
    assert.equal(issued.fingerprint,result.fingerprint)
    assert.equal(issued.serial_sha256,sha('none'))
    assert.deepEqual(JSON.parse(fs.readFileSync(dir+task+'.json')).task,result)
    assert(!fs.readdirSync(dir).some(file=>file.endsWith('.pending')))
    server=await start()
    await upload(server,false,false,false,null,'restarted')
    await stop()
    console.log('wrong address and bytes refused, missing board failed before programming, spent grant fenced')
}
const limit=setTimeout(()=>{child?.kill();process.exit(1)},20000)
run().then(()=>clearTimeout(limit)).catch(err=>{child?.kill();throw err})
JS
