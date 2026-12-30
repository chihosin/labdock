// Run with a disposable, paired loopback fixture. No OpenWrt service calls.
const { chromium } = require('playwright');
const { readFileSync } = require('node:fs');
const { execFileSync, spawn } = require('node:child_process');
const { once } = require('node:events');
const assert = require('node:assert/strict');
const source = readFileSync('packaging/openwrt/luci/root/www/luci-static/resources/view/labdock.js', 'utf8');
const [bin, socket] = process.argv.slice(2);
const call = (method, input) => JSON.parse(execFileSync(bin, ['rpcd', '--socket', socket, 'call', method],
    { input: JSON.stringify(input), timeout: 3000 }));

async function run(browser) {
    const state = call('status', {});
    assert.match(state.endpoint, /^127\.0\.0\.1:\d+$/);
    assert.equal(state.serial_transport.enabled, false);
    assert.equal(state.serial_transport.available, true);
    assert.equal(state.interfaces[0].id, 'probe-fixture');
    const page = await browser.newPage({viewport:{width:360,height:740}});
    let reads = 0;
    await page.exposeFunction('owner', (method, ...args) => {
        if (method === 'status') {
            reads++;
            return call('status', {});
        }
        assert.equal(method, 'serial_transport');
        return call(method, {revision:args[0], enabled:args[1]});
    });
    await page.evaluate(async source => {
        const rpc = {declare: d => (...args) => window.owner(d.method, ...args)};
        const poll = {add(f, seconds) { if (seconds !== 5) throw Error(); window.refresh = f; }};
        const view = new Function('view','rpc','poll','ui','L',source)(
            {extend:v=>v}, rpc, poll, {}, {hasViewPermission:()=>true});
        document.body.append(await view.render());
    }, source);
    assert.equal(reads, 1);
    const button = name => page.getByRole('button', { name, exact:true });
    for (const [toggle, channel] of [['启用 QUIC','QUIC'], ['关闭 QUIC','TCP']]) {
        const next = toggle === '启用 QUIC' ? '关闭 QUIC' : '启用 QUIC';
        await button(toggle).click({timeout:3000});
        await button(next).waitFor({timeout:3000});
        await page.evaluate(() => window.refresh());
        const bridge = spawn(bin, ['--endpoint', state.endpoint, 'bridge','serial','serial-00']);
        const done = once(bridge,'exit');
        try {
            const [banner] = await once(bridge.stdout, 'data', {signal: AbortSignal.timeout(5000)});
            assert.equal(JSON.parse(banner).host, '127.0.0.1');
            await page.evaluate(() => window.refresh());
            assert.ok(await button(next).isDisabled());
            assert.ok((await page.locator('body').innerText()).includes(channel + ' 1'));
        } finally {
            bridge.kill();
            assert.equal((await done)[0], 0);
        }
        for (let i=0; i<20 && await button(next).isDisabled(); i++) {
            await page.evaluate(() => window.refresh());
        }
    }
    assert.equal(call('status',{}).serial_transport.listening, false);
    console.log('Paired LuCI fixture passed. Status reads including manual refreshes', reads);
}

(async () => {
    const browser = await chromium.launch({channel:'chrome', headless:true});
    try { await run(browser); } finally { await browser.close(); }
})().catch(error => {console.error(error); process.exitCode=1;});
