// Run the firmware's LuCI JS against a loopback-only echo service and rpcd adapter.
// Usage: LABDOCK_BIN=... node tools/lab/luci-console.cjs PRIVATE_LUCI_RESOURCES [THEME_DIR]
const assert = require('node:assert/strict');
const {readFileSync, mkdtempSync, mkdirSync, rmSync} = require('node:fs');
const {join} = require('node:path');
const {chromium} = require('playwright');
const {spawn, execFileSync} = require('node:child_process');
const {once} = require('node:events');
const bin = process.env.LABDOCK_BIN || 'target/debug/labdock';
const [resources, theme] = process.argv.slice(2);
const root = mkdtempSync('/tmp/labdock-ui-');
const scratch = join(root,'scratch');
mkdirSync(join(root,'state'),{mode:0o700});
mkdirSync(scratch,{mode:0o700});
const assets = new Map(['luci','rpc','ui','form','validation','uci','fs','cbi'].map(name =>
    ['/assets/'+name+'.js', readFileSync(join(resources,name+'.js'))]));
assets.set('/assets/view/meshbus/labdock.js', readFileSync('packaging/openwrt/luci/root/www/luci-static/resources/view/meshbus/labdock.js'));

function rpc(method, args) {
    assert(['status','console'].includes(method));
    return JSON.parse(execFileSync(bin,['rpcd','--socket',join(scratch,'admin.sock'),'call',method],
        {input:JSON.stringify(args),timeout:4000}));
}
async function exercise(browser) {
    const page = await browser.newPage({serviceWorkers:'block',viewport:{width:1000,height:740}});
    const errors = [];
    let loseAck = false;
    page.on('pageerror', error=>errors.push(error.message));
    await page.route('**/*', async route=>{
        const request=route.request(), path=new URL(request.url()).pathname;
        if(path==='/'){
            const env={scriptname:'/cgi-bin/luci',resource:'/assets',ubuspath:'/ubus',
                nodespec:{satisfied:true,readonly:false},sessionid:'0'.repeat(32)};
            const body='<!doctype html><meta charset="utf-8"><div id="maincontent" class="container"><div id="view"></div></div>'+
                '<script src="/assets/cbi.js"></script><script src="/assets/luci.js"></script>'+
                '<script>window.L=new LuCI('+JSON.stringify(env)+');L.require("view.meshbus.labdock");</script>';
            return route.fulfill({contentType:'text/html',body});
        }
        if(assets.has(path))return route.fulfill({contentType:'text/javascript',body:assets.get(path)});
        if(request.method()!=='POST')return route.abort();
        const reply=msg=>{
            const value=msg.params?.[1]==='meshbus.labdock'?rpc(msg.params[2],msg.params[3]):{};
            if (loseAck && value.events) value.events = value.events.filter(e=>e.event!=='ack');
            return {jsonrpc:'2.0',id:msg.id,result:[0,value]};
        };
        const msg=request.postDataJSON();
        return route.fulfill({json:Array.isArray(msg)?msg.map(reply):reply(msg)});
    });
    page.setDefaultTimeout(7500);
    await page.goto('http://luci.test/');
    if(theme)await page.addStyleTag({content:readFileSync(join(theme,'cascade.css'),'utf8')});
    await page.getByText('设备',{exact:true}).click();
    const row=page.locator('.labdock-devices tr').filter({hasText:'serial-00'}).first();
    await row.getByText('控制台',{exact:true}).click();
    const term=page.locator('.labdock-terminal');
    const click = text=>term.getByText(text,{exact:true}).click();
    const wait = text=>term.getByText(text,{exact:true}).waitFor();
    await click('打开并监听');
    await wait('监听中');
    assert(await term.locator('input').isDisabled());
    await click('申请输入');
    await wait('交互中');
    await term.locator('select[aria-label="行尾"]').selectOption({label:'无行尾'});
    await term.locator('input').fill('<img src=x>');
    await click('发送');
    await wait('<img src=x>');
    await click('清屏');
    await click('回放 16 KiB');
    await wait('<img src=x>');
    assert.equal(await term.locator('img').count(),0);
    await click('释放输入');
    await wait('监听中');
    await page.setViewportSize({width:375,height:844});
    if(theme)await page.addStyleTag({content:readFileSync(join(theme,'mobile.css'),'utf8')});
    assert(await term.evaluate(t=>t.scrollWidth<=t.clientWidth+1));
    await click('申请输入');
    await wait('交互中');
    loseAck = true;
    await term.locator('input').fill('unknown');
    await click('发送');
    await term.locator('[aria-label="实时输出"]').filter({hasText:'unknown'}).waitFor();
    await click('断开并关闭');
    await term.waitFor({state:'hidden'});
    await page.getByText(/发送结果未知/).waitFor();
    assert.deepEqual(errors,[]);
}
(async()=>{
    const owner=spawn(bin,['serve','--fixture-only','--bind','127.0.0.1:0','--no-tui','--local-admin',
        '--state-dir',join(root,'state'),'--staging-dir',scratch]);
    let browser;
    try {
        await Promise.race([once(owner.stdout,'data'),once(owner,'exit').then(()=>{throw Error('fixture startup failed');})]);
        browser=await chromium.launch({channel:'chrome',headless:true});
        await exercise(browser);
        await browser.close();
        assert(!rpc('status',{}).interfaces.some(r=>r.operation));
        console.log('LuCI console, echo, replay, release and detach passed');
    } finally {
        if(browser)await browser.close();
        if(owner.exitCode===null){owner.kill();await once(owner,'exit');}
        rmSync(root,{recursive:true,force:true});
    }
})().catch(e=>{console.error(e);process.exitCode=1;});
